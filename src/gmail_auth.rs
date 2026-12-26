use crate::{
    apps, config,
    credentials::{load_account, save_account},
    http::{AccessToken, Connection, HttpError, form, unescape_bytes},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HWND,
        Security::Cryptography::*,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{PCWSTR, w},
};

pub type Result<T> = std::result::Result<T, String>;
const SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";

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

pub fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Google’s response is missing {key}."))
}

pub fn authorize(owner: isize, path: &Path) -> Result<(Account, String)> {
    let mut input = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(64 * 1024).read_to_end(&mut input))
        .map_err(|_| "Could not read the Google OAuth JSON file.".to_owned())?;
    let parsed: Value = serde_json::from_slice(&input)
        .map_err(|_| "Choose a Google OAuth client JSON for a Desktop app.".to_owned())?;
    let client: Client = serde_json::from_value(parsed["installed"].clone())
        .map_err(|_| "Choose a Google OAuth client JSON for a Desktop app.".to_owned())?;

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

fn callback(listener: TcpListener, state: &str) -> Result<String> {
    let until = Instant::now() + Duration::from_secs(180);
    while Instant::now() < until {
        let (mut stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
        let mut request = String::new();
        if BufReader::new(&mut stream)
            .take(8192)
            .read_line(&mut request)
            .is_err()
        {
            continue;
        }
        let target = request
            .strip_prefix("GET ")
            .and_then(|line| line.split_whitespace().next());
        let Some(query) = target.and_then(|target| target.strip_prefix("/oauth?")) else {
            continue;
        };
        let values: std::collections::HashMap<_, _> = query
            .split('&')
            .filter_map(|part| part.split_once('='))
            .filter_map(|(name, value)| unescape(value).map(|value| (name, value)))
            .collect();
        if values.get("state").is_none_or(|value| value != state) {
            continue;
        }
        let code = values.get("code").filter(|code| !code.is_empty());
        let message = if code.is_some() {
            "Authorization received. You can close this tab and return to Indexer."
        } else {
            "Authorization was cancelled. You can close this tab and return to Indexer."
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
            message.len()
        );
        return code
            .cloned()
            .ok_or_else(|| "Mail sign-in was cancelled.".into());
    }
    Err("Mail sign-in timed out. Try signing in again.".into())
}

fn unescape(value: &str) -> Option<String> {
    String::from_utf8(unescape_bytes(value)?).ok()
}

const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64_url(bytes: &[u8]) -> String {
    let mut output = String::new();
    for group in bytes.chunks(3) {
        let first = group[0];
        let second = group.get(1).copied().unwrap_or_default();
        let third = group.get(2).copied().unwrap_or_default();
        output.push(BASE64[(first >> 2) as usize] as char);
        output.push(BASE64[((first & 3) * 16 + (second >> 4)) as usize] as char);
        if group.len() > 1 {
            output.push(BASE64[((second & 15) * 4 + (third >> 6)) as usize] as char);
        }
        if group.len() > 2 {
            output.push(BASE64[(third & 63) as usize] as char);
        }
    }
    output
}

pub fn decode_base64(value: &str) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(value.len() * 3 / 4);
    let mut bits = 0;
    let mut carry = 0u16;
    for byte in value.trim_end_matches('=').bytes() {
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        carry = (carry << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((carry >> bits) as u8);
            carry &= (1 << bits) - 1;
        }
    }
    (bits != 6 && carry == 0).then_some(decoded)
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_preserves_oauth_and_message_bytes() {
        for input in [b"".as_slice(), b"f", b"fo", b"foo", &[0xff, 0x80, 0, 0x22]] {
            let encoded = base64_url(input);
            assert_eq!(decode_base64(&encoded).as_deref(), Some(input));
        }
        assert_eq!(
            decode_base64("SsO2aG4=").as_deref(),
            Some("Jöhn".as_bytes())
        );
        assert!(decode_base64("!invalid!").is_none());
    }
}
