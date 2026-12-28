//! Signing in to Microsoft mail and reading it through Microsoft Graph.

use super::{
    https::Https,
    mail::{self, Provider},
};
use crate::config;
use indexer_core::{
    gmail::Service,
    microsoft::{GRAPH, PREFER, SCOPES, valid_client_id},
    net::{AccessToken, HttpError},
};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;

const AUTHORITY: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
const TOKEN: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";

/// The application id last used, which is not a secret.
pub fn client_id() -> String {
    mail::file("microsoft-client.txt")
        .ok()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|id| id.trim().to_owned())
        .unwrap_or_default()
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Microsoft’s response is missing {key}."))
}

fn token(https: &Https, fields: &[(&str, &str)]) -> Result<Value> {
    https
        .post_form(TOKEN, fields)
        .map_err(|error| error.to_string())
}

/// A fresh access token. Microsoft replaces the refresh token as it goes.
fn access(https: &Https) -> Result<String> {
    let mut saved = Provider::Microsoft.load_secret()?;
    let tokens = token(
        https,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", field(&saved, "client_id")?),
            ("scope", SCOPES),
            ("refresh_token", field(&saved, "refresh_token")?),
        ],
    )?;
    if let Some(refresh) = tokens["refresh_token"]
        .as_str()
        .filter(|value| !value.is_empty() && saved["refresh_token"] != **value)
    {
        saved["refresh_token"] = refresh.into();
        Provider::Microsoft.save_secret(&saved)?;
    }
    Ok(field(&tokens, "access_token")?.to_owned())
}

pub struct Graph {
    https: Https,
    token: AccessToken,
}

impl Graph {
    fn new(https: &Https, access: String) -> Result<Self> {
        let token =
            AccessToken::new(access).ok_or("Microsoft returned an invalid access token.")?;
        Ok(Self {
            https: https.clone(),
            token,
        })
    }
}

impl Service for Graph {
    fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
        let url = format!("{GRAPH}{path}");
        self.token
            .send(|token| self.https.get_with(&url, token, &[("Prefer", PREFER)]))
    }

    fn date(&self, millis: &str) -> Result<f64> {
        mail::unix_seconds(millis)
    }
}

/// A signed-in connection that renews its token during long syncs.
pub fn api(https: &Https) -> Result<Graph> {
    let mut graph = Graph::new(https, access(https)?)?;
    let renewing = https.clone();
    graph.token = graph.token.renewable(move || access(&renewing));
    Ok(graph)
}

pub fn connect(https: &Https, client_id: &str) -> Result<()> {
    let client_id = client_id.trim();
    if !valid_client_id(client_id) {
        return Err("Enter the Application (client) ID from Microsoft Entra.".into());
    }
    std::fs::create_dir_all(config::data_directory()?).map_err(|error| error.to_string())?;
    std::fs::write(mail::file("microsoft-client.txt")?, client_id)
        .map_err(|error| error.to_string())?;
    let grant = mail::authorize(
        AUTHORITY,
        "localhost",
        0,
        client_id,
        SCOPES,
        &[("prompt", "select_account"), ("response_mode", "query")],
    )?;
    let tokens = token(
        https,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("scope", SCOPES),
            ("redirect_uri", &grant.redirect),
            ("code_verifier", &grant.verifier),
            ("code", &grant.code),
        ],
    )?;
    let granted = field(&tokens, "scope")?.split_whitespace().any(|scope| {
        scope
            .rsplit('/')
            .next()
            .is_some_and(|scope| scope.eq_ignore_ascii_case("Mail.Read"))
    });
    if !granted {
        return Err("Read-only Microsoft mail access was not granted.".into());
    }
    let profile = Graph::new(https, field(&tokens, "access_token")?.to_owned())?
        .get("/v1.0/me?$select=id,mail,userPrincipalName")
        .map_err(|error| error.to_string())?;
    let email = field(&profile, "mail").or_else(|_| field(&profile, "userPrincipalName"))?;
    let id = field(&profile, "id")?;
    // Keep only the data of the account that is signed in.
    if Provider::Microsoft
        .account()
        .is_some_and(|(previous, _)| previous != id)
    {
        Provider::Microsoft.remove_index()?;
    }
    Provider::Microsoft.save_secret(&json!({
        "client_id": client_id,
        "refresh_token": field(&tokens, "refresh_token")?,
    }))?;
    std::fs::write(
        mail::file("microsoft-account.txt")?,
        format!("{id}\n{email}"),
    )
    .map_err(|error| error.to_string())
}
