//! The Windows side of Slack and Teams: connections, sign-in and saved tokens.

use super::Result;
use crate::{
    credentials, gmail_auth,
    http::{Connection, HttpError, form},
};
use indexer_core::chat::{
    self, Account, Client, Kind, Registration, apply_tokens, authorization, check_token_response,
    code_fields, expired, identify, refresh_fields, token_endpoint,
};
use serde_json::Value;
use windows::core::{HSTRING, PCWSTR};

fn connection(host: &str) -> std::result::Result<Connection, HttpError> {
    let host = HSTRING::from(host);
    Connection::new(PCWSTR(host.as_ptr()))
}

fn request_token(source: Kind, tenant: Option<&str>, fields: &[(&str, &str)]) -> Result<Value> {
    let (host, path) = token_endpoint(source, tenant);
    let value = connection(host)
        .and_then(|http| http.request(&path, None, Some(&form(fields))))
        .map_err(|error| {
            format!(
                "{} authorization failed (HTTP {}). Check the registration and permissions.",
                source.label(),
                error.0
            )
        })?;
    check_token_response(source, &value)?;
    Ok(value)
}

fn api_host(source: Kind) -> &'static str {
    match source {
        Kind::Slack => "slack.com",
        Kind::Teams => "graph.microsoft.com",
    }
}

pub(super) fn authorize(source: Kind, owner: isize, registration: Registration) -> Result<Account> {
    let request = authorization(source, &registration)?;
    let client = registration.client.as_str();
    let [code, redirect, verifier] = gmail_auth::browser_authorize_at(
        owner,
        &request.endpoint,
        "localhost",
        client,
        request.scope,
        request.options,
        request.port,
    )?;
    let fields = code_fields(source, client, &redirect, &code, &verifier);
    let response = request_token(source, registration.tenant.as_deref(), &fields)?;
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
    apply_tokens(source, &mut account, &response)?;
    let connection = connection(api_host(source)).map_err(|error| error.to_string())?;
    let send = |path: &str, token: &str| connection.request(path, Some(token), None);
    let token = account.access.clone();
    let access = || Ok(token.clone());
    let stay = || false;
    identify(
        &Client::new(source, &send, &access, &stay),
        &mut account,
        &response,
    )?;
    Ok(account)
}

fn refresh_access(source: Kind, account: &mut Account) -> Result<()> {
    if !expired(account) {
        return Ok(());
    }
    let fields = refresh_fields(source, account)?;
    let response = request_token(source, account.tenant.as_deref(), &fields)?;
    apply_tokens(source, account, &response)?;
    let key = match source {
        Kind::Slack => super::Source::Slack,
        Kind::Teams => super::Source::Teams,
    };
    credentials::save_account(&key.credential_file(), account)
}

pub(super) fn scan(
    source: Kind,
    account: &mut Account,
    cancelled: &impl Fn() -> bool,
    sync: &chat::Sync<'_>,
) -> Result<usize> {
    let workspace = account.workspace_url.clone();
    let account = std::cell::RefCell::new(account);
    let access = || {
        let mut account = account.borrow_mut();
        refresh_access(source, &mut account)?;
        Ok(account.access.clone())
    };
    let connection = connection(api_host(source)).map_err(|error| error.to_string())?;
    let send = |path: &str, token: &str| connection.request(path, Some(token), None);
    chat::scan(
        &Client::new(source, &send, &access, cancelled),
        workspace.as_deref(),
        sync,
    )
}
