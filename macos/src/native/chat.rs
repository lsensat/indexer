//! Slack and Teams on macOS: sign-ins kept in the Keychain, and one thread per service
//! that keeps its index up to date. Reading the services is shared with Windows.

use super::{
    https::Https,
    mail::{self, authorize, file},
};
use crate::config;
use dispatch2::DispatchQueue;
use indexer_core::{
    builtin,
    chat::{
        self, Account, Client, Kind, Registration, apply_tokens, authorization,
        check_token_response, code_fields, expired, identify, refresh_fields, token_endpoint,
    },
    sqlite::Database,
};
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

type Result<T> = std::result::Result<T, String>;

const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);

fn key(kind: Kind) -> &'static str {
    match kind {
        Kind::Slack => "slack",
        Kind::Teams => "teams",
    }
}

fn read_line(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(file(name).ok()?).ok()?;
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

fn write_line(name: &str, value: &str) -> Result<()> {
    std::fs::create_dir_all(config::data_directory()?).map_err(|error| error.to_string())?;
    std::fs::write(file(name)?, value).map_err(|error| error.to_string())
}

/// The app identifiers last typed in, which are not secrets.
pub fn client_id(kind: Kind) -> String {
    read_line(&format!("{}-client.txt", key(kind))).unwrap_or_default()
}

pub fn teams_tenant() -> String {
    read_line("teams-tenant.txt").unwrap_or_default()
}

/// Whether signing in needs nothing typed.
pub fn built_in(kind: Kind) -> bool {
    match kind {
        Kind::Slack => builtin::slack().is_some(),
        Kind::Teams => builtin::teams().is_some(),
    }
}

pub fn registration(kind: Kind, client: &str, tenant: &str) -> Result<Registration> {
    let (client, tenant) = match kind {
        Kind::Slack => (builtin::slack().unwrap_or(client), tenant),
        Kind::Teams => builtin::teams().map_or((client, tenant), |(client, tenant)| {
            (client, tenant.unwrap_or(""))
        }),
    };
    match kind {
        Kind::Slack => Registration::slack(client)
            .ok_or_else(|| "Enter the Slack app's Client ID, such as 123456.789012.".into()),
        Kind::Teams => Registration::teams(client, Some(tenant))
            .ok_or_else(|| "Enter the Application (client) ID, and a valid tenant or none.".into()),
    }
}

/// The name of the signed-in account. Not secret, so searching needs no Keychain access.
pub fn account_label(kind: Kind) -> Option<String> {
    read_line(&format!("{}-account.txt", key(kind)))
}

pub fn database(kind: Kind, write: bool) -> Result<Database> {
    let path = file(&format!("{}.db", key(kind)))?;
    let db = Database::connect(&path, write)?;
    if write {
        db.execute(chat::SCHEMA)?;
        chat::initialize(&db)?;
    }
    Ok(db)
}

fn database_files(kind: Kind) -> [String; 3] {
    ["db", "db-wal", "db-shm"].map(|extension| format!("{}.{extension}", key(kind)))
}

/// Messages indexed, bytes on disk and the time of the last sync.
pub fn info(kind: Kind) -> (Option<u64>, u64, Option<String>) {
    let count = account_label(kind)
        .and_then(|_| database(kind, false).and_then(|db| chat::count(&db)).ok());
    let bytes = database_files(kind)
        .iter()
        .filter_map(|name| std::fs::metadata(file(name).ok()?).ok())
        .map(|metadata| metadata.len())
        .sum();
    (
        count,
        bytes,
        read_line(&format!("{}-synced.txt", key(kind))),
    )
}

/// What the Settings window shows when nothing is running.
pub fn status(kind: Kind) -> String {
    let Some(label) = account_label(kind) else {
        return "Not connected.".into();
    };
    match info(kind) {
        (Some(count), _, synced) => format!(
            "{label}\n{count} messages indexed · last sync: {}",
            synced.unwrap_or_else(|| "not finished".into())
        ),
        _ => format!("{label} · waiting for the first sync"),
    }
}

fn remove_index(kind: Kind) -> Result<()> {
    let mut names = database_files(kind).to_vec();
    names.push(format!("{}-synced.txt", key(kind)));
    for name in names {
        match std::fs::remove_file(file(&name)?) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "Could not clear local {} data. {error}",
                    kind.label()
                ));
            }
        }
    }
    Ok(())
}

fn load(kind: Kind) -> Result<Account> {
    let bytes = get_generic_password(mail::KEYCHAIN_SERVICE, key(kind))
        .map_err(|_| "Could not read the sign-in from the Keychain.")?;
    serde_json::from_slice(&bytes).map_err(|_| "The saved sign-in is invalid.".into())
}

fn save(kind: Kind, account: &Account) -> Result<()> {
    let bytes = serde_json::to_vec(account).map_err(|error| error.to_string())?;
    set_generic_password(mail::KEYCHAIN_SERVICE, key(kind), &bytes)
        .map_err(|error| format!("Could not save the sign-in in the Keychain. {error}"))
}

fn request_token(
    https: &Https,
    kind: Kind,
    tenant: Option<&str>,
    fields: &[(&str, &str)],
) -> Result<Value> {
    let (host, path) = token_endpoint(kind, tenant);
    let value = https
        .post_form(&format!("https://{host}{path}"), fields)
        .map_err(|error| error.to_string())?;
    check_token_response(kind, &value)?;
    Ok(value)
}

fn api_url(kind: Kind, path: &str) -> String {
    let host = match kind {
        Kind::Slack => "slack.com",
        Kind::Teams => "graph.microsoft.com",
    };
    format!("https://{host}{path}")
}

fn connect(https: &Https, kind: Kind, registration: Registration) -> Result<()> {
    let suffix = key(kind);
    write_line(&format!("{suffix}-client.txt"), &registration.client)?;
    if kind == Kind::Teams {
        write_line(
            "teams-tenant.txt",
            registration.tenant.as_deref().unwrap_or(""),
        )?;
    }
    let request = authorization(kind, &registration)?;
    let grant = authorize(
        &request.endpoint,
        "localhost",
        request.port,
        &registration.client,
        request.scope,
        request.options,
    )?;
    let fields = code_fields(
        kind,
        &registration.client,
        &grant.redirect,
        &grant.code,
        &grant.verifier,
    );
    let response = request_token(https, kind, registration.tenant.as_deref(), &fields)?;
    let mut account = Account {
        identity: String::new(),
        label: String::new(),
        client: registration.client,
        tenant: registration.tenant,
        access: String::new(),
        refresh: None,
        expires: 0,
        workspace_url: None,
    };
    apply_tokens(kind, &mut account, &response)?;
    let token = account.access.clone();
    let send = |path: &str, token: &str| https.get(&api_url(kind, path), token);
    let access = || Ok(token.clone());
    let stay = || false;
    identify(
        &Client::new(kind, &send, &access, &stay),
        &mut account,
        &response,
    )?;
    // Keep only the data of the account that is signed in.
    if !load(kind).is_ok_and(|previous| previous.identity == account.identity) {
        remove_index(kind)?;
    }
    save(kind, &account)?;
    write_line(&format!("{suffix}-account.txt"), &account.label)
}

fn disconnect(kind: Kind) -> Result<()> {
    let _ = delete_generic_password(mail::KEYCHAIN_SERVICE, key(kind));
    let _ = std::fs::remove_file(file(&format!("{}-account.txt", key(kind)))?);
    remove_index(kind)
}

fn sync(https: &Https, kind: Kind, stop: &AtomicBool, show: Show) -> Result<()> {
    let Some(label) = account_label(kind) else {
        return Ok(());
    };
    publish(show, kind, format!("{label}\nSyncing…"));
    let account = RefCell::new(load(kind)?);
    let workspace = account.borrow().workspace_url.clone();
    let db = database(kind, true)?;
    let progress = |checked| {
        publish(
            show,
            kind,
            format!("{label}\nSyncing… {checked} messages checked"),
        );
    };
    let checkpoints = chat::Sync::begin(&db, chat::now(), &progress)?;
    let send = |path: &str, token: &str| https.get(&api_url(kind, path), token);
    let access = || {
        let mut account = account.borrow_mut();
        if expired(&account) {
            let response = {
                let fields = refresh_fields(kind, &account)?;
                request_token(https, kind, account.tenant.as_deref(), &fields)?
            };
            apply_tokens(kind, &mut account, &response)?;
            save(kind, &account)?;
        }
        Ok(account.access.clone())
    };
    let cancelled = || stop.load(Ordering::Relaxed);
    let restricted = chat::scan(
        &Client::new(kind, &send, &access, &cancelled),
        workspace.as_deref(),
        &checkpoints,
    )?;
    if cancelled() {
        return Err("Indexing stopped.".into());
    }
    checkpoints.finish(restricted == 0)?;
    let now = db.prepare(c"SELECT strftime('%Y-%m-%d %H:%M','now','localtime')")?;
    now.next()?;
    let mut synced = now.text(0);
    if restricted > 0 {
        synced.push_str(&format!(" ({restricted} conversations unavailable)"));
    }
    write_line(&format!("{}-synced.txt", key(kind)), &synced)
}

/// Runs on the main thread with a service's latest state.
pub type Show = fn(Kind, String);

fn publish(show: Show, kind: Kind, status: String) {
    DispatchQueue::main().exec_async(move || show(kind, status));
}

enum Request {
    Connect(Registration),
    Disconnect,
    Sync,
    Enabled(bool),
}

pub struct Chat {
    requests: Sender<Request>,
    /// Interrupts a running sync.
    stop: Arc<AtomicBool>,
}

impl Chat {
    pub fn start(kind: Kind, enabled: bool, show: Show) -> Self {
        let (requests, queue) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || {
            let https = Https::new();
            let mut enabled = enabled;
            let mut request = Some(Request::Sync);
            loop {
                let run = || sync(&https, kind, &stopped, show);
                let result = match request.take() {
                    Some(Request::Connect(registration)) => {
                        stopped.store(false, Ordering::Relaxed);
                        publish(show, kind, "Finish signing in with your browser…".into());
                        connect(&https, kind, registration)
                            .and_then(|()| if enabled { run() } else { Ok(()) })
                    }
                    Some(Request::Disconnect) => {
                        stopped.store(false, Ordering::Relaxed);
                        disconnect(kind)
                    }
                    Some(Request::Enabled(value)) => {
                        stopped.store(false, Ordering::Relaxed);
                        enabled = value;
                        if value { run() } else { remove_index(kind) }
                    }
                    Some(Request::Sync) if enabled => run(),
                    Some(Request::Sync) | None => Ok(()),
                };
                let wait = if result.is_ok() { INTERVAL } else { RETRY };
                match result {
                    Ok(()) => publish(show, kind, status(kind)),
                    Err(error) => publish(show, kind, format!("{}\n{error}", status(kind))),
                }
                request = match queue.recv_timeout(wait) {
                    Ok(next) => Some(next),
                    Err(RecvTimeoutError::Timeout) => Some(Request::Sync),
                    Err(RecvTimeoutError::Disconnected) => return,
                };
            }
        });
        Self { requests, stop }
    }

    fn send(&self, request: Request) {
        let _ = self.requests.send(request);
    }

    pub fn connect(&self, registration: Registration) {
        self.send(Request::Connect(registration));
    }

    pub fn disconnect(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.send(Request::Disconnect);
    }

    pub fn sync_now(&self) {
        self.send(Request::Sync);
    }

    /// Turning indexing off also deletes the local index.
    pub fn set_enabled(&self, enabled: bool) {
        if !enabled {
            self.stop.store(true, Ordering::Relaxed);
        }
        self.send(Request::Enabled(enabled));
    }
}
