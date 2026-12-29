use crate::{
    apps, config,
    credentials::{load_account, save_account},
    http::{AccessToken, Connection, HttpError, form},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, io::Read, net::TcpListener, path::Path};
use windows::{
    Win32::{
        Foundation::HWND,
        Security::Cryptography::*,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{PCWSTR, w},
};

pub type Result<T> = std::result::Result<T, String>;
use indexer_core::oauth::{GMAIL_SCOPE as SCOPE, base64_url, callback};
pub use indexer_core::oauth::{decode_base64, required};

#[derive(Deserialize, Serialize)]
pub struct Client {
    client_id: String,
    client_secret: String,
}

#[derive(Deserialize, Serialize)]
pub struct Account {
    pub email: String,
    client: Client,
    refresh_token: String,
}

pub fn connected() -> bool {
    config::data_directory().is_ok_and(|dir| dir.join("gmail-account.bin").is_file())
}

impl Account {
    pub fn load() -> Result<Self> {
        load_account("gmail-account")
    }

    pub fn save(&self) -> Result<()> {
        save_account("gmail-account", self)
    }

    pub fn access(&self) -> Result<String> {
        let token = token(
            &self.client,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &self.refresh_token),
            ],
        )?;
        Ok(required(&token, "access_token")?.to_owned())
    }
}

/// The registration to sign in with: the chosen file, or the one built into the app.
fn client(path: Option<&Path>) -> Result<Client> {
    let Some(path) = path else {
        let (id, secret) =
            indexer_core::builtin::google().ok_or("Choose a Google OAuth client JSON file.")?;
        return Ok(Client {
            client_id: id.into(),
            client_secret: secret.into(),
        });
    };
    let mut input = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(64 * 1024).read_to_end(&mut input))
        .map_err(|_| "Could not read the Google OAuth JSON file.".to_owned())?;
    let parsed: Value = serde_json::from_slice(&input)
        .map_err(|_| "Choose a Google OAuth client JSON for a Desktop app.".to_owned())?;
    serde_json::from_value(parsed["installed"].clone())
        .map_err(|_| "Choose a Google OAuth client JSON for a Desktop app.".to_owned())
}

pub fn authorize(owner: isize, path: Option<&Path>) -> Result<(Account, String)> {
    let client = client(path)?;

    let [code, redirect, verifier] = browser_authorize(
        owner,
        "https://accounts.google.com/o/oauth2/v2/auth",
        "127.0.0.1",
        &client.client_id,
        SCOPE,
        &[
            ("access_type", "offline"),
            ("prompt", "consent select_account"),
        ],
    )?;
    let tokens = token(
        &client,
        &[
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
            ("code", &code),
        ],
    )?;
    if !tokens["scope"]
        .as_str()
        .is_some_and(|scopes| scopes.split_whitespace().any(|scope| scope == SCOPE))
    {
        return Err("Read-only Gmail access was not granted.".into());
    }
    let access = required(&tokens, "access_token")?.to_owned();
    let profile = Api::new(access.clone(), || Err("Sign-in is in progress.".into()))?
        .get("/profile")
        .map_err(|e| e.to_string())?;
    let account = Account {
        email: required(&profile, "emailAddress")?.to_owned(),
        client,
        refresh_token: required(&tokens, "refresh_token")?.to_owned(),
    };
    Ok((account, access))
}

pub(crate) fn browser_authorize(
    owner: isize,
    endpoint: &str,
    host: &str,
    client_id: &str,
    scope: &str,
    options: &[(&str, &str)],
) -> Result<[String; 3]> {
    browser_authorize_at(owner, endpoint, host, client_id, scope, options, 0)
}

pub(crate) fn browser_authorize_at(
    owner: isize,
    endpoint: &str,
    host: &str,
    client_id: &str,
    scope: &str,
    options: &[(&str, &str)],
    port: u16,
) -> Result<[String; 3]> {
    let mut random = [0; 64];
    let mut hash = [0; 32];
    let verifier = unsafe {
        BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
            .ok()
            .map_err(|e| e.to_string())?;
        let verifier = base64_url(&random[..32]);
        let mut algorithm = BCRYPT_ALG_HANDLE::default();
        BCryptOpenAlgorithmProvider(
            &mut algorithm,
            BCRYPT_SHA256_ALGORITHM,
            PCWSTR::null(),
            Default::default(),
        )
        .ok()
        .map_err(|e| e.to_string())?;
        let status = BCryptHash(algorithm, None, verifier.as_bytes(), &mut hash);
        let _ = BCryptCloseAlgorithmProvider(algorithm, 0);
        status.ok().map_err(|e| e.to_string())?;
        verifier
    };
    let state = base64_url(&random[32..]);
    let challenge = base64_url(&hash);
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://{host}:{port}/oauth");
    let mut parameters = vec![
        ("client_id", client_id),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ];
    if !scope.is_empty() {
        parameters.push(("scope", scope));
    }
    parameters.extend_from_slice(options);
    let query = form(&parameters);
    let opened = unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let opened = apps::shell_open(HWND(owner as *mut _), &format!("{endpoint}?{query}"));
        if com {
            CoUninitialize();
        }
        opened
    };
    if !opened {
        return Err("Could not open the browser for sign-in.".into());
    }
    let code = callback(listener, &state)?;
    Ok([code, redirect, verifier])
}

pub struct Api {
    connection: Connection,
    access: AccessToken,
}

impl Api {
    pub fn new(access: String, renew: impl Fn() -> Result<String> + 'static) -> Result<Self> {
        let access = AccessToken::new(access)
            .ok_or("Google returned an invalid access token.")?
            .renewable(renew);
        let connection = Connection::new(w!("gmail.googleapis.com")).map_err(|e| e.to_string())?;
        Ok(Self { connection, access })
    }

    pub fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
        let path = format!("/gmail/v1/users/me{path}");
        self.access
            .send(|access| self.connection.request(&path, Some(access), None))
    }
}

fn token(client: &Client, fields: &[(&str, &str)]) -> Result<Value> {
    let mut fields = fields.to_vec();
    fields.extend([
        ("client_id", client.client_id.as_str()),
        ("client_secret", client.client_secret.as_str()),
    ]);
    Connection::new(w!("oauth2.googleapis.com"))
        .and_then(|connection| connection.request("/token", None, Some(&form(&fields))))
        .map_err(|e| e.to_string())
}
