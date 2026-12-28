//! Gmail on macOS: sign-in kept in the Keychain, and a thread that keeps the index
//! up to date.

use super::https::Https;
use crate::config;
use dispatch2::DispatchQueue;
use indexer_core::{
    gmail::{self, Service},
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

const KEYCHAIN_SERVICE: &str = "com.indexer.macos";
const KEYCHAIN_ACCOUNT: &str = "gmail";
const INTERVAL: Duration = Duration::from_secs(300);

fn file(name: &str) -> Result<PathBuf> {
    config::data_directory().map(|folder| folder.join(name))
}

/// The signed-in address. It is not secret, so searching needs no Keychain access.
pub fn connected_email() -> Option<String> {
    let email = std::fs::read_to_string(file("gmail-email.txt").ok()?).ok()?;
    Some(email.trim().to_owned()).filter(|email| !email.is_empty())
}

pub fn database(write: bool) -> Result<Database> {
    let path = file("gmail.db")?;
    let db = Database::connect(&path, write)?;
    if write {
        db.execute(gmail::SCHEMA)?;
    }
    Ok(db)
}

/// What the Settings window shows when nothing is running.
pub fn status() -> String {
    let Some(email) = connected_email() else {
        return "Not connected.".into();
    };
    let Ok(count) = database(false).and_then(|db| gmail::count(&db, &email)) else {
        return format!("{email} · waiting for the first sync");
    };
    let synced = file("gmail-synced.txt")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_else(|| "never".into());
    format!("{email}\n{count} messages indexed · last sync: {synced}")
}

/// Messages indexed, bytes on disk and the time of the last sync.
pub fn info() -> (Option<u64>, u64, Option<String>) {
    let count = connected_email().and_then(|email| {
        database(false)
            .and_then(|db| gmail::count(&db, &email))
            .ok()
    });
    let bytes = ["gmail.db", "gmail.db-wal", "gmail.db-shm"]
        .iter()
        .filter_map(|name| std::fs::metadata(file(name).ok()?).ok())
        .map(|metadata| metadata.len())
        .sum();
    let synced = std::fs::read_to_string(file("gmail-synced.txt").unwrap_or_default()).ok();
    (count, bytes, synced)
}

fn remove_index() -> Result<()> {
    for name in [
        "gmail.db",
        "gmail.db-wal",
        "gmail.db-shm",
        "gmail-synced.txt",
    ] {
        match std::fs::remove_file(file(name)?) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Could not clear local Gmail data. {error}")),
        }
    }
    Ok(())
}

struct Account {
    client_id: String,
    client_secret: String,
    refresh_token: String,
}

impl Account {
    fn load() -> Result<Self> {
        let bytes = get_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
            .map_err(|_| "Could not read the Gmail sign-in from the Keychain.")?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| "The saved sign-in is invalid.")?;
        Ok(Self {
            client_id: required(&value, "client_id")?.to_owned(),
            client_secret: required(&value, "client_secret")?.to_owned(),
            refresh_token: required(&value, "refresh_token")?.to_owned(),
        })
    }

    fn save(&self) -> Result<()> {
        let value = json!({
            "client_id": self.client_id,
            "client_secret": self.client_secret,
            "refresh_token": self.refresh_token,
        });
        set_generic_password(
            KEYCHAIN_SERVICE,
            KEYCHAIN_ACCOUNT,
            value.to_string().as_bytes(),
        )
        .map_err(|error| format!("Could not save the sign-in in the Keychain. {error}"))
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

    /// Stored as Unix seconds.
    fn date(&self, millis: &str) -> Result<f64> {
        millis
            .parse::<u64>()
            .map(|millis| (millis / 1000) as f64)
            .map_err(|_| "Invalid Gmail date.".into())
    }
}

/// Opens the browser for consent and waits, for up to three minutes, for it to return.
fn connect(https: &Https, client_file: &Path) -> Result<()> {
    let mut input = Vec::new();
    std::fs::File::open(client_file)
        .and_then(|file| file.take(64 * 1024).read_to_end(&mut input))
        .map_err(|_| "Could not read the Google OAuth JSON file.")?;
    let wrong_file = "Choose a Google OAuth client JSON for a Desktop app.";
    let parsed: Value = serde_json::from_slice(&input).map_err(|_| wrong_file)?;
    let client = &parsed["installed"];
    let mut account = Account {
        client_id: required(client, "client_id")
            .map_err(|_| wrong_file)?
            .to_owned(),
        client_secret: required(client, "client_secret")
            .map_err(|_| wrong_file)?
            .to_owned(),
        refresh_token: String::new(),
    };

    let mut random = [0; 64];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut random))
        .map_err(|error| error.to_string())?;
    let verifier = base64_url(&random[..32]);
    let state = base64_url(&random[32..]);
    let challenge = base64_url(&Sha256::digest(verifier.as_bytes()));
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/oauth");
    let query = form(&[
        ("client_id", &account.client_id),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("scope", GMAIL_SCOPE),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("access_type", "offline"),
        ("prompt", "consent select_account"),
    ]);
    let opened = Command::new("/usr/bin/open")
        .arg(format!(
            "https://accounts.google.com/o/oauth2/v2/auth?{query}"
        ))
        .status()
        .is_ok_and(|status| status.success());
    if !opened {
        return Err("Could not open the browser for sign-in.".into());
    }
    let code = callback(listener, &state)?;

    let tokens = account.token(
        https,
        vec![
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
            ("code", &code),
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
    if connected_email().is_some_and(|previous| previous != email) {
        remove_index()?;
    }
    account.save()?;
    std::fs::create_dir_all(config::data_directory()?).map_err(|error| error.to_string())?;
    std::fs::write(file("gmail-email.txt")?, email).map_err(|error| error.to_string())
}

fn disconnect() -> Result<()> {
    let _ = delete_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT);
    let _ = std::fs::remove_file(file("gmail-email.txt")?);
    remove_index()
}

fn sync(https: &Https, stop: &AtomicBool, show: fn(String)) -> Result<()> {
    let Some(email) = connected_email() else {
        return Ok(());
    };
    publish(show, format!("{email}\nSyncing…"));
    let account = Account::load()?;
    let mut api = Api::new(https.clone(), account.access(https)?)?;
    let renewing = https.clone();
    api.token = api
        .token
        .renewable(move || Account::load()?.access(&renewing));
    let db = database(true)?;
    let unread = gmail::sync_index(
        &api,
        &db,
        &email,
        &|| stop.load(Ordering::Relaxed),
        &|count| publish(show, format!("{email}\nSyncing… {count} new messages")),
    )?;
    let now = db.prepare(c"SELECT strftime('%Y-%m-%d %H:%M','now','localtime')")?;
    now.next()?;
    let mut synced = now.text(0);
    if unread > 0 {
        synced.push_str(&format!(" ({unread} could not be read, will retry)"));
    }
    std::fs::write(file("gmail-synced.txt")?, synced).map_err(|error| error.to_string())
}

fn publish(show: fn(String), status: String) {
    DispatchQueue::main().exec_async(move || show(status));
}

enum Request {
    Connect(PathBuf),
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
    pub fn start(enabled: bool, show: fn(String)) -> Self {
        let (requests, queue) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || {
            let https = Https::new();
            let mut enabled = enabled;
            let mut request = Some(Request::Sync);
            loop {
                let result = match request.take() {
                    Some(Request::Connect(path)) => {
                        publish(show, "Finish signing in with your browser…".into());
                        connect(&https, &path).and_then(|()| {
                            if enabled {
                                sync(&https, &stopped, show)
                            } else {
                                Ok(())
                            }
                        })
                    }
                    Some(Request::Disconnect) => {
                        stopped.store(false, Ordering::Relaxed);
                        disconnect()
                    }
                    Some(Request::Enabled(value)) => {
                        stopped.store(false, Ordering::Relaxed);
                        enabled = value;
                        if value {
                            sync(&https, &stopped, show)
                        } else {
                            remove_index()
                        }
                    }
                    Some(Request::Sync) if enabled => sync(&https, &stopped, show),
                    Some(Request::Sync) | None => Ok(()),
                };
                match result {
                    Ok(()) => publish(show, status()),
                    Err(error) => publish(show, format!("{}\n{error}", status())),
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

    pub fn connect(&self, client_file: PathBuf) {
        self.send(Request::Connect(client_file));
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
