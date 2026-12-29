//! Mail on macOS: sign-ins kept in the Keychain, and one thread per provider that
//! keeps its index up to date. Microsoft specifics are in `microsoft`.

use super::{https::Https, microsoft};
use crate::config;
use dispatch2::DispatchQueue;
use indexer_core::{
    gmail::{self, Hit, Service},
    microsoft as graph,
    net::{AccessToken, HttpError, form},
    oauth::{GMAIL_SCOPE, base64_url, callback, required},
    sqlite::Database,
};
use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

type Result<T> = std::result::Result<T, String>;

pub const KEYCHAIN_SERVICE: &str = "com.indexer.macos";
const INTERVAL: Duration = Duration::from_secs(300);

pub fn file(name: &str) -> Result<PathBuf> {
    config::data_directory().map(|folder| folder.join(name))
}

fn read_line(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(file(name).ok()?).ok()?;
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Provider {
    Gmail,
    Microsoft,
}

impl Provider {
    pub const ALL: [Self; 2] = [Self::Gmail, Self::Microsoft];

    pub fn label(self) -> &'static str {
        match self {
            Self::Gmail => "Gmail",
            Self::Microsoft => "Microsoft",
        }
    }

    /// The name its files and Keychain item start with.
    fn key(self) -> &'static str {
        match self {
            Self::Gmail => "gmail",
            Self::Microsoft => "microsoft",
        }
    }

    /// The signed-in account: what its messages are stored under, and its address.
    /// Neither is secret, so searching needs no Keychain access.
    pub fn account(self) -> Option<(String, String)> {
        match self {
            Self::Gmail => {
                let email = read_line("gmail-email.txt")?;
                Some((email.clone(), email))
            }
            Self::Microsoft => {
                let text = read_line("microsoft-account.txt")?;
                let (id, email) = text.split_once('\n')?;
                Some((id.to_owned(), email.to_owned()))
            }
        }
    }

    pub fn database(self, write: bool) -> Result<Database> {
        let path = file(&format!("{}.db", self.key()))?;
        let db = Database::connect(&path, write)?;
        if write {
            db.execute(match self {
                Self::Gmail => gmail::SCHEMA,
                Self::Microsoft => graph::SCHEMA,
            })?;
        }
        Ok(db)
    }

    pub fn search(self, account: &str, words: &str, limit: usize) -> Result<Vec<Hit>> {
        let db = self.database(false)?;
        match self {
            Self::Gmail => gmail::search(&db, account, words, limit),
            Self::Microsoft => graph::search(&db, account, words, limit),
        }
    }

    fn count(self, account: &str) -> Result<u64> {
        let db = self.database(false)?;
        match self {
            Self::Gmail => gmail::count(&db, account),
            Self::Microsoft => graph::count(&db, account),
        }
    }

    fn database_files(self) -> [String; 3] {
        ["db", "db-wal", "db-shm"].map(|extension| format!("{}.{extension}", self.key()))
    }

    fn synced_file(self) -> String {
        format!("{}-synced.txt", self.key())
    }

    /// Messages indexed, bytes on disk and the time of the last sync.
    pub fn info(self) -> (Option<u64>, u64, Option<String>) {
        let count = self.account().and_then(|(key, _)| self.count(&key).ok());
        let bytes = self
            .database_files()
            .iter()
            .filter_map(|name| std::fs::metadata(file(name).ok()?).ok())
            .map(|metadata| metadata.len())
            .sum();
        (count, bytes, read_line(&self.synced_file()))
    }

    /// What the Settings window shows when nothing is running.
    pub fn status(self) -> String {
        let Some((key, email)) = self.account() else {
            return "Not connected.".into();
        };
        let Ok(count) = self.count(&key) else {
            return format!("{email} · waiting for the first sync");
        };
        let synced = read_line(&self.synced_file()).unwrap_or_else(|| "never".into());
        format!("{email}\n{count} messages indexed · last sync: {synced}")
    }

    pub fn remove_index(self) -> Result<()> {
        let mut names = self.database_files().to_vec();
        names.push(self.synced_file());
        for name in names {
            match std::fs::remove_file(file(&name)?) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(format!(
                        "Could not clear local {} data. {error}",
                        self.label()
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn load_secret(self) -> Result<Value> {
        let bytes = get_generic_password(KEYCHAIN_SERVICE, self.key())
            .map_err(|_| "Could not read the sign-in from the Keychain.")?;
        serde_json::from_slice(&bytes).map_err(|_| "The saved sign-in is invalid.".into())
    }

    pub fn save_secret(self, value: &Value) -> Result<()> {
        set_generic_password(KEYCHAIN_SERVICE, self.key(), value.to_string().as_bytes())
            .map_err(|error| format!("Could not save the sign-in in the Keychain. {error}"))
    }

    fn connect(self, https: &Https, input: &str) -> Result<()> {
        match self {
            // An empty input means the built-in registration.
            Self::Gmail => {
                connect_gmail(https, Some(input).filter(|i| !i.is_empty()).map(Path::new))
            }
            Self::Microsoft => microsoft::connect(https, input),
        }
    }

    fn disconnect(self) -> Result<()> {
        let _ = delete_generic_password(KEYCHAIN_SERVICE, self.key());
        let account = match self {
            Self::Gmail => "gmail-email.txt",
            Self::Microsoft => "microsoft-account.txt",
        };
        let _ = std::fs::remove_file(file(account)?);
        self.remove_index()
    }

    fn sync(self, https: &Https, stop: &AtomicBool, show: Show) -> Result<()> {
        let Some((key, email)) = self.account() else {
            return Ok(());
        };
        publish(show, self, format!("{email}\nSyncing…"));
        let db = self.database(true)?;
        let cancelled = || stop.load(Ordering::Relaxed);
        let progress = |count| publish(show, self, format!("{email}\nSyncing… {count} messages"));
        let unread = match self {
            Self::Gmail => gmail::sync_index(&gmail_api(https)?, &db, &key, &cancelled, &progress)?,
            Self::Microsoft => {
                graph::sync_index(&microsoft::api(https)?, &db, &key, &cancelled, &progress)?;
                if cancelled() {
                    return Err("Microsoft mail sync stopped.".into());
                }
                0
            }
        };
        let now = db.prepare(c"SELECT strftime('%Y-%m-%d %H:%M','now','localtime')")?;
        now.next()?;
        let mut synced = now.text(0);
        if unread > 0 {
            synced.push_str(&format!(" ({unread} could not be read, will retry)"));
        }
        std::fs::write(file(&self.synced_file())?, synced).map_err(|error| error.to_string())
    }
}

/// Stored as Unix seconds.
pub fn unix_seconds(millis: &str) -> Result<f64> {
    millis
        .parse::<u64>()
        .map(|millis| (millis / 1000) as f64)
        .map_err(|_| "Invalid message date.".into())
}

struct Account {
    client_id: String,
    client_secret: String,
    refresh_token: String,
}

impl Account {
    fn load() -> Result<Self> {
        let value = Provider::Gmail.load_secret()?;
        Ok(Self {
            client_id: required(&value, "client_id")?.to_owned(),
            client_secret: required(&value, "client_secret")?.to_owned(),
            refresh_token: required(&value, "refresh_token")?.to_owned(),
        })
    }

    fn save(&self) -> Result<()> {
        Provider::Gmail.save_secret(&json!({
            "client_id": self.client_id,
            "client_secret": self.client_secret,
            "refresh_token": self.refresh_token,
        }))
    }

    fn token<'a>(&'a self, https: &Https, mut fields: Vec<(&'a str, &'a str)>) -> Result<Value> {
        fields.push(("client_id", &self.client_id));
        fields.push(("client_secret", &self.client_secret));
        https
            .post_form("https://oauth2.googleapis.com/token", &fields)
            .map_err(|error| error.to_string())
    }

    fn access(&self, https: &Https) -> Result<String> {
        let token = self.token(
            https,
            vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", &self.refresh_token),
            ],
        )?;
        Ok(required(&token, "access_token")?.to_owned())
    }
}

struct Api {
    https: Https,
    token: AccessToken,
}

impl Api {
    fn new(https: Https, access: String) -> Result<Self> {
        let token = AccessToken::new(access).ok_or("Google returned an invalid access token.")?;
        Ok(Self { https, token })
    }
}

impl Service for Api {
    fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
        let url = format!("https://gmail.googleapis.com/gmail/v1/users/me{path}");
        self.token.send(|token| self.https.get(&url, token))
    }

    fn date(&self, millis: &str) -> Result<f64> {
        unix_seconds(millis)
    }
}

/// The values a finished browser sign-in is exchanged for tokens with.
pub struct Grant {
    pub code: String,
    pub redirect: String,
    pub verifier: String,
}

/// Opens the browser for consent and waits, for up to three minutes, for it to return.
pub fn authorize(
    endpoint: &str,
    host: &str,
    port: u16,
    client_id: &str,
    scope: &str,
    options: &[(&str, &str)],
) -> Result<Grant> {
    let mut random = [0; 64];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut random))
        .map_err(|error| error.to_string())?;
    let verifier = base64_url(&random[..32]);
    let state = base64_url(&random[32..]);
    let challenge = base64_url(&Sha256::digest(verifier.as_bytes()));
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    let redirect = format!("http://{host}:{port}/oauth");
    let mut fields = vec![
        ("client_id", client_id),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ];
    if !scope.is_empty() {
        fields.push(("scope", scope));
    }
    fields.extend_from_slice(options);
    let opened = Command::new("/usr/bin/open")
        .arg(format!("{endpoint}?{}", form(&fields)))
        .status()
        .is_ok_and(|status| status.success());
    if !opened {
        return Err("Could not open the browser for sign-in.".into());
    }
    let code = callback(listener, &state)?;
    Ok(Grant {
        code,
        redirect,
        verifier,
    })
}

/// The registration to sign in with: the chosen file, or the one built into the app.
fn gmail_client(client_file: Option<&Path>) -> Result<(String, String)> {
    let Some(client_file) = client_file else {
        let (id, secret) =
            indexer_core::builtin::google().ok_or("Choose a Google OAuth client JSON file.")?;
        return Ok((id.to_owned(), secret.to_owned()));
    };
    let mut input = Vec::new();
    std::fs::File::open(client_file)
        .and_then(|file| file.take(64 * 1024).read_to_end(&mut input))
        .map_err(|_| "Could not read the Google OAuth JSON file.")?;
    let wrong_file = "Choose a Google OAuth client JSON for a Desktop app.";
    let parsed: Value = serde_json::from_slice(&input).map_err(|_| wrong_file)?;
    let client = &parsed["installed"];
    Ok((
        required(client, "client_id")
            .map_err(|_| wrong_file)?
            .to_owned(),
        required(client, "client_secret")
            .map_err(|_| wrong_file)?
            .to_owned(),
    ))
}

fn connect_gmail(https: &Https, client_file: Option<&Path>) -> Result<()> {
    let (client_id, client_secret) = gmail_client(client_file)?;
    let mut account = Account {
        client_id,
        client_secret,
        refresh_token: String::new(),
    };

    let grant = authorize(
        "https://accounts.google.com/o/oauth2/v2/auth",
        "127.0.0.1",
        0,
        &account.client_id,
        GMAIL_SCOPE,
        &[
            ("access_type", "offline"),
            ("prompt", "consent select_account"),
        ],
    )?;

    let tokens = account.token(
        https,
        vec![
            ("grant_type", "authorization_code"),
            ("redirect_uri", &grant.redirect),
            ("code_verifier", &grant.verifier),
            ("code", &grant.code),
        ],
    )?;
    if !tokens["scope"]
        .as_str()
        .is_some_and(|scopes| scopes.split_whitespace().any(|scope| scope == GMAIL_SCOPE))
    {
        return Err("Read-only Gmail access was not granted.".into());
    }
    account.refresh_token = required(&tokens, "refresh_token")?.to_owned();
    let api = Api::new(https.clone(), required(&tokens, "access_token")?.to_owned())?;
    let profile = api.get("/profile").map_err(|error| error.to_string())?;
    let email = required(&profile, "emailAddress")?;
    // Keep only the data of the account that is signed in.
    if Provider::Gmail
        .account()
        .is_some_and(|(previous, _)| previous != email)
    {
        Provider::Gmail.remove_index()?;
    }
    account.save()?;
    std::fs::create_dir_all(config::data_directory()?).map_err(|error| error.to_string())?;
    std::fs::write(file("gmail-email.txt")?, email).map_err(|error| error.to_string())
}

fn gmail_api(https: &Https) -> Result<Api> {
    let mut api = Api::new(https.clone(), Account::load()?.access(https)?)?;
    let renewing = https.clone();
    api.token = api
        .token
        .renewable(move || Account::load()?.access(&renewing));
    Ok(api)
}

/// Runs on the main thread with a provider's latest state.
pub type Show = fn(Provider, String);

fn publish(show: Show, provider: Provider, status: String) {
    DispatchQueue::main().exec_async(move || show(provider, status));
}

enum Request {
    /// With the OAuth file for Gmail, or the application id for Microsoft.
    Connect(String),
    Disconnect,
    Sync,
    Enabled(bool),
}

pub struct Mail {
    requests: Sender<Request>,
    /// Interrupts a running sync.
    stop: Arc<AtomicBool>,
}

impl Mail {
    /// `show` runs on the main thread whenever there is something new to report.
    pub fn start(provider: Provider, enabled: bool, show: Show) -> Self {
        let (requests, queue) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || {
            let https = Https::new();
            let mut enabled = enabled;
            let mut request = Some(Request::Sync);
            loop {
                let sync = || provider.sync(&https, &stopped, show);
                let result = match request.take() {
                    Some(Request::Connect(input)) => {
                        stopped.store(false, Ordering::Relaxed);
                        let waiting = "Finish signing in with your browser…";
                        publish(show, provider, waiting.into());
                        provider
                            .connect(&https, &input)
                            .and_then(|()| if enabled { sync() } else { Ok(()) })
                    }
                    Some(Request::Disconnect) => {
                        stopped.store(false, Ordering::Relaxed);
                        provider.disconnect()
                    }
                    Some(Request::Enabled(value)) => {
                        stopped.store(false, Ordering::Relaxed);
                        enabled = value;
                        if value {
                            sync()
                        } else {
                            provider.remove_index()
                        }
                    }
                    Some(Request::Sync) if enabled => sync(),
                    Some(Request::Sync) | None => Ok(()),
                };
                match result {
                    Ok(()) => publish(show, provider, provider.status()),
                    Err(error) => {
                        publish(show, provider, format!("{}\n{error}", provider.status()))
                    }
                }
                request = match queue.recv_timeout(INTERVAL) {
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

    pub fn connect(&self, input: String) {
        self.send(Request::Connect(input));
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
