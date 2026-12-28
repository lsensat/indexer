use crate::{
    config, credentials, gmail,
    gmail_auth::{self, Result},
    http::{AccessToken, Connection, HttpError, form},
    mail_filter::Query,
    mail_index::Search,
    outlook::{Message, Preview},
    sqlite::Database,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::RwLock;
use windows::core::w;

pub(crate) use indexer_core::microsoft::utc_millis;
pub use indexer_core::microsoft::valid_client_id;
use indexer_core::{
    gmail::Service,
    microsoft::{PREFER, SCHEMA, SCOPES, count, outlook_url, sync_index},
};

const ACCOUNT_FILE: &str = "microsoft-mail-account";

const AUTHORITY: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
const TOKEN_PATH: &str = "/common/oauth2/v2.0/token";
static ACCOUNT_FILES: RwLock<()> = RwLock::new(());

#[derive(Deserialize, Serialize)]
struct Account {
    id: String,
    email: String,
    client_id: String,
    refresh_token: String,
}

impl Account {
    fn load() -> Result<Self> {
        credentials::load_account(ACCOUNT_FILE)
    }
    fn save(&self) -> Result<()> {
        credentials::save_account(ACCOUNT_FILE, self)
    }

    fn access(&mut self) -> Result<String> {
        let tokens = token(&[
            ("grant_type", "refresh_token"),
            ("client_id", &self.client_id),
            ("scope", SCOPES),
            ("refresh_token", &self.refresh_token),
        ])?;
        if let Some(refresh) = tokens["refresh_token"]
            .as_str()
            .filter(|value| !value.is_empty() && *value != self.refresh_token)
        {
            self.refresh_token = refresh.into();
            self.save()?;
        }
        Ok(field(&tokens, "access_token")?.into())
    }
}

pub fn connected() -> bool {
    config::data_directory().is_ok_and(|dir| dir.join(format!("{ACCOUNT_FILE}.bin")).is_file())
}

pub fn client_id() -> String {
    Account::load()
        .ok()
        .map(|account| account.client_id)
        .or_else(|| option_env!("INDEXER_MICROSOFT_CLIENT_ID").map(str::to_owned))
        .unwrap_or_default()
}

fn database(write: bool) -> Result<Database> {
    let path =
        config::data_directory()?.join(crate::storage_info::IndexSource::MicrosoftMail.filename());
    let db = Database::connect(&path, write)?;
    if write {
        db.execute(SCHEMA)?;
    }
    Ok(db)
}

fn token(fields: &[(&str, &str)]) -> Result<Value> {
    Connection::new(w!("login.microsoftonline.com"))
        .and_then(|connection| connection.request(TOKEN_PATH, None, Some(&form(fields))))
        .map_err(|error| error.to_string())
}

fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("Microsoft’s response is missing {key}."))
}

pub fn connect(owner: isize, client_id: String) -> Result<()> {
    if !valid_client_id(&client_id) {
        return Err("Enter the Application (client) ID from Microsoft Entra.".into());
    }
    let [code, redirect, verifier] = gmail_auth::browser_authorize(
        owner,
        AUTHORITY,
        "localhost",
        &client_id,
        SCOPES,
        &[("prompt", "select_account"), ("response_mode", "query")],
    )?;
    let tokens = token(&[
        ("grant_type", "authorization_code"),
        ("client_id", &client_id),
        ("scope", SCOPES),
        ("redirect_uri", &redirect),
        ("code_verifier", &verifier),
        ("code", &code),
    ])?;
    let scope = field(&tokens, "scope")?;
    if !scope.split_whitespace().any(|scope| {
        scope
            .rsplit('/')
            .next()
            .is_some_and(|scope| scope.eq_ignore_ascii_case("Mail.Read"))
    }) {
        return Err("Read-only Microsoft mail access was not granted.".into());
    }
    let profile = Graph::new(field(&tokens, "access_token")?)?
        .get("/v1.0/me?$select=id,mail,userPrincipalName")
        .map_err(|e| e.to_string())?;
    let email = field(&profile, "mail")
        .or_else(|_| field(&profile, "userPrincipalName"))?
        .to_owned();
    let account = Account {
        id: field(&profile, "id")?.into(),
        email,
        client_id,
        refresh_token: field(&tokens, "refresh_token")?.into(),
    };
    let _guard = ACCOUNT_FILES.write().map_err(|e| e.to_string())?;
    let db = database(true)?;
    let remove = db.prepare(c"DELETE FROM message WHERE account<>?1")?;
    remove.bind(1, &account.id)?;
    remove.run()?;
    let remove = db.prepare(c"DELETE FROM folder_state WHERE account<>?1")?;
    remove.bind(1, &account.id)?;
    remove.run()?;
    account.save()
}

pub fn disconnect() -> Result<()> {
    let _guard = ACCOUNT_FILES.write().map_err(|e| e.to_string())?;
    let dir = config::data_directory()?;
    let account_files = [format!("{ACCOUNT_FILE}.bin"), format!("{ACCOUNT_FILE}.tmp")];
    let index_files = crate::storage_info::IndexSource::MicrosoftMail.database_files();
    for name in account_files.into_iter().chain(index_files) {
        match std::fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "Could not clear local Microsoft mail data. {error}"
                ));
            }
        }
    }
    Ok(())
}

pub fn status() -> String {
    if !connected() {
        return "Microsoft account disconnected.".into();
    }
    let Ok(_guard) = ACCOUNT_FILES.try_read() else {
        return "Updating Microsoft connection…".into();
    };
    let Ok(account) = Account::load() else {
        return "Microsoft sign-in could not be read. Sign in again.".into();
    };
    index_status(&account)
        .unwrap_or_else(|_| format!("{} · Waiting for the first sync", account.email))
}

fn index_status(account: &Account) -> Result<String> {
    let db = database(false)?;
    Ok(format!(
        "{} · {} Microsoft messages indexed",
        account.email,
        count(&db, &account.id)?
    ))
}

struct Graph {
    connection: Connection,
    token: AccessToken,
}

impl Graph {
    fn new(token: &str) -> Result<Self> {
        let token =
            AccessToken::new(token.into()).ok_or("Microsoft returned an invalid access token.")?;
        Ok(Self {
            connection: Connection::new(w!("graph.microsoft.com")).map_err(|e| e.to_string())?,
            token,
        })
    }

    fn renewing(mut self, renew: impl Fn() -> Result<String> + 'static) -> Self {
        self.token = self.token.renewable(renew);
        self
    }
}

impl Service for Graph {
    fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
        let headers = format!("Prefer: {PREFER}\r\n");
        self.token.send(|token| {
            self.connection
                .request_with_headers(path, Some(token), None, &headers)
        })
    }

    fn date(&self, millis: &str) -> Result<f64> {
        gmail::local_date(millis)
    }
}

pub fn sync(cancelled: impl Fn() -> bool, progress: impl Fn(usize)) -> Result<String> {
    progress(0);
    let mut account = Account::load()?;
    let access = account.access()?;
    let graph = Graph::new(&access)?.renewing(|| Account::load()?.access());
    let db = database(true)?;
    sync_index(&graph, &db, &account.id, &cancelled, &progress)?;
    if cancelled() {
        return Err("Microsoft mail sync stopped.".into());
    }
    let status = index_status(&account)?;
    crate::storage_info::record_sync(&db)?;
    Ok(status)
}

pub fn search(query: &Query, cancelled: impl Fn() -> bool) -> Result<Search> {
    let _guard = ACCOUNT_FILES.read().map_err(|e| e.to_string())?;
    let account = Account::load()?;
    let db = database(false)?;
    let statement = db.prepare(
        c"SELECT id, subject, sender, recipient, cc, received, attachments, body
        FROM message WHERE account=?1 AND received>=CAST(?2 AS REAL) AND received<=CAST(?3 AS REAL)
        AND (?4='' OR attachments=CAST(?4 AS INTEGER)) ORDER BY received DESC",
    )?;
    statement.bind(1, &account.id)?;
    gmail::filter_cloud_index(
        &statement,
        &account.email,
        &format!("microsoft:{}", account.id),
        count(&db, &account.id)?,
        query,
        cancelled,
    )
}

pub fn is_microsoft(message: &Message) -> bool {
    message.store_id.starts_with("microsoft:")
}

fn identity(message: &Message) -> Result<&str> {
    message
        .store_id
        .strip_prefix("microsoft:")
        .ok_or_else(|| "Invalid Microsoft message.".into())
}

pub fn preview(message: &Message) -> Result<Preview> {
    let _guard = ACCOUNT_FILES.read().map_err(|e| e.to_string())?;
    let db = database(false)?;
    let row = db.prepare(
        c"SELECT subject,sender,recipient,cc,body FROM message WHERE account=?1 AND id=?2",
    )?;
    row.bind(1, identity(message)?)?;
    row.bind(2, &message.entry_id)?;
    if !row.next()? {
        return Err("The Microsoft message is no longer indexed.".into());
    }
    Ok(Preview {
        subject: row.text(0),
        sender: gmail::contact(&row.text(1)),
        recipients: gmail::contacts(&row.text(2)),
        cc: gmail::contacts(&row.text(3)),
        body: row.text(4),
    })
}

pub fn open_info(message: &Message) -> Result<(Option<String>, String)> {
    let _guard = ACCOUNT_FILES
        .try_read()
        .map_err(|_| "Microsoft connection is changing.")?;
    let db = database(false)?;
    let row = db.prepare(c"SELECT web_link,internet_id FROM message WHERE account=?1 AND id=?2")?;
    row.bind(1, identity(message)?)?;
    row.bind(2, &message.entry_id)?;
    if !row.next()? {
        return Err("The Microsoft message is no longer indexed.".into());
    }
    let url = row.text(0);
    Ok((outlook_url(&url).then_some(url), row.text(1)))
}

pub fn web_link_for(account: &str, internet_id: &str) -> Option<String> {
    let _guard = ACCOUNT_FILES.try_read().ok()?;
    let active = Account::load().ok()?;
    if !active.email.eq_ignore_ascii_case(account) {
        return None;
    }
    let id = crate::spark_mail::trimmed_message_id(internet_id);
    if id.is_empty() {
        return None;
    }
    let db = database(false).ok()?;
    let row = db.prepare(c"SELECT DISTINCT web_link FROM message WHERE account=?1 AND (internet_id=?2 OR internet_id=?3)
        AND web_link<>'' LIMIT 2").ok()?;
    row.bind(1, &active.id).ok()?;
    row.bind(2, id).ok()?;
    row.bind(3, &format!("<{id}>")).ok()?;
    if !row.next().ok()? {
        return None;
    }
    let url = row.text(0);
    (!row.next().ok()? && outlook_url(&url)).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexer_core::microsoft::{apply_page, graph_path};
    use std::path::Path;

    struct Local;

    impl Service for Local {
        fn get(&self, _: &str) -> std::result::Result<Value, HttpError> {
            Err(HttpError::status(404))
        }

        fn date(&self, millis: &str) -> Result<f64> {
            gmail::local_date(millis)
        }
    }

    #[test]
    fn delta_deletion_does_not_remove_message_moved_to_another_folder() -> Result<()> {
        let db = Database::connect(Path::new(":memory:"), true)?;
        db.execute(SCHEMA)?;
        let message = serde_json::json!({"id":"msg","subject":"Résumé", "receivedDateTime":"2025-01-04T12:15:00Z",
            "webLink":"https://outlook.office.com/owa/","body":{"contentType":"text","content":"Fórmula especial"},
            "hasAttachments":true,"from":{"emailAddress":{"name":"Jane, Doe","address":"jane@example.com"}}});
        apply_page(&Local, &db, "test", "inbox", std::slice::from_ref(&message))?;
        apply_page(
            &Local,
            &db,
            "test",
            "archive",
            std::slice::from_ref(&message),
        )?;
        apply_page(
            &Local,
            &db,
            "test",
            "inbox",
            &[serde_json::json!({"id":"msg","@removed":{"reason":"deleted"}})],
        )?;
        assert_eq!(count(&db, "test")?, 1);
        let row = db.prepare(
            c"SELECT id,subject,sender,recipient,cc,received,attachments,body FROM message
            WHERE received>=CAST(?2 AS REAL) AND received<=CAST(?3 AS REAL)
            AND (?4='' OR attachments=CAST(?4 AS INTEGER))",
        )?;
        let results = gmail::filter_cloud_index(
            &row,
            "demo@example.com",
            "microsoft:test",
            1,
            &Query::parse("\"formula especial\" in the body with attachments, from:jane"),
            || false,
        )?;
        assert_eq!(results.messages.len(), 1);
        assert_eq!(results.messages[0].sender, "Jane, Doe");
        assert!(outlook_url("https://outlook.office.com/owa/?ItemID=abc"));
        assert!(!outlook_url("https://outlook.office.com.evil.example/owa/"));
        assert!(graph_path("https://graph.microsoft.com/v1.0/me/messages/delta").is_ok());
        assert!(graph_path("https://graph.microsoft.com.evil.example/v1.0/me").is_err());
        Ok(())
    }
}
