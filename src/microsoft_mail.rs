use crate::{
    config, credentials, gmail,
    gmail_auth::{self, Result},
    http::{AccessToken, Connection, HttpError, escape, form},
    mail_filter::Query,
    mail_index::Search,
    outlook::{Message, Preview},
    sqlite::Database,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, sync::RwLock};
use windows::core::w;

const ACCOUNT_FILE: &str = "microsoft-mail-account";
const AUTHORITY: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";
const TOKEN_PATH: &str = "/common/oauth2/v2.0/token";
const SCOPES: &str =
    "https://graph.microsoft.com/Mail.Read https://graph.microsoft.com/User.Read offline_access";
const GRAPH: &str = "https://graph.microsoft.com";
const GRAPH_HEADERS: &str =
    "Prefer: IdType=\"ImmutableId\", outlook.body-content-type=\"text\", odata.maxpagesize=25\r\n";
const SCHEMA: &std::ffi::CStr = c"
PRAGMA journal_mode=WAL;
PRAGMA secure_delete=ON;
CREATE TABLE IF NOT EXISTS message (
    account TEXT NOT NULL, id TEXT NOT NULL, folder TEXT NOT NULL, web_link TEXT NOT NULL,
    internet_id TEXT NOT NULL, subject TEXT NOT NULL, sender TEXT NOT NULL,
    recipient TEXT NOT NULL, cc TEXT NOT NULL, received REAL NOT NULL,
    attachments INTEGER NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY (account, id)
);
CREATE INDEX IF NOT EXISTS message_date ON message(account, received DESC);
CREATE INDEX IF NOT EXISTS message_folder ON message(account, folder);
CREATE TABLE IF NOT EXISTS folder_state (
    account TEXT NOT NULL, folder TEXT NOT NULL, cursor TEXT NOT NULL,
    PRIMARY KEY (account, folder)
);";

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

pub fn valid_client_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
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

    fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
        self.token.send(|token| {
            self.connection
                .request_with_headers(path, Some(token), None, GRAPH_HEADERS)
        })
    }
}

fn graph_path(link: &str) -> Result<&str> {
    link.strip_prefix(GRAPH)
        .filter(|path| path.starts_with("/v1.0/") && !path.chars().any(char::is_control))
        .ok_or_else(|| "Microsoft returned an invalid sync link.".into())
}

fn entries(page: &Value) -> Result<&[Value]> {
    page["value"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "Microsoft returned an invalid mail page.".into())
}

pub fn sync(cancelled: impl Fn() -> bool, progress: impl Fn(usize)) -> Result<String> {
    progress(0);
    let mut account = Account::load()?;
    let access = account.access()?;
    let graph = Graph::new(&access)?.renewing(|| Account::load()?.access());
    let db = database(true)?;
    let folders = list_folders(&graph, &cancelled)?;
    let known = {
        let state = db.prepare(c"SELECT folder FROM folder_state WHERE account=?1")?;
        state.bind(1, &account.id)?;
        let mut known = Vec::new();
        while state.next()? {
            known.push(state.text(0));
        }
        known
    };
    for folder in known.into_iter().filter(|folder| !folders.contains(folder)) {
        if cancelled() {
            return Err("Microsoft mail sync stopped.".into());
        }
        db.transaction(|| {
            clear_folder(&db, &account.id, &folder)?;
            let remove = db.prepare(c"DELETE FROM folder_state WHERE account=?1 AND folder=?2")?;
            remove.bind(1, &account.id)?;
            remove.bind(2, &folder)?;
            remove.run()
        })?;
    }
    let mut processed = 0;
    for folder in folders {
        sync_folder(&db, &graph, &account.id, &folder, &cancelled, |count| {
            processed += count;
            progress(processed);
        })?;
    }
    if cancelled() {
        return Err("Microsoft mail sync stopped.".into());
    }
    let status = index_status(&account)?;
    crate::storage_info::record_sync(&db)?;
    Ok(status)
}

fn list_folders(graph: &Graph, cancelled: &impl Fn() -> bool) -> Result<HashSet<String>> {
    let mut pages = vec!["/v1.0/me/mailFolders?$select=id,childFolderCount&$top=100".to_owned()];
    let mut folders = HashSet::new();
    while let Some(path) = pages.pop() {
        if cancelled() {
            return Err("Microsoft mail sync stopped.".into());
        }
        let page = graph.get(&path).map_err(|e| e.to_string())?;
        if let Some(next) = page["@odata.nextLink"].as_str() {
            pages.push(graph_path(next)?.into());
        }
        for folder in entries(&page)? {
            let id = field(folder, "id")?;
            if folders.insert(id.into()) && folder["childFolderCount"].as_u64().unwrap_or(0) > 0 {
                pages.push(format!(
                    "/v1.0/me/mailFolders/{}/childFolders?$select=id,childFolderCount&$top=100",
                    escape(id)
                ));
            }
        }
    }
    Ok(folders)
}

fn sync_folder(
    db: &Database,
    graph: &Graph,
    account: &str,
    folder: &str,
    cancelled: &impl Fn() -> bool,
    mut progress: impl FnMut(usize),
) -> Result<()> {
    let initial = format!(
        "/v1.0/me/mailFolders/{}/messages/delta?$select=id,internetMessageId,webLink,subject,from,sender,toRecipients,ccRecipients,body,receivedDateTime,sentDateTime,createdDateTime,hasAttachments",
        escape(folder)
    );
    let cursor = {
        let cursor =
            db.prepare(c"SELECT cursor FROM folder_state WHERE account=?1 AND folder=?2")?;
        cursor.bind(1, account)?;
        cursor.bind(2, folder)?;
        if cursor.next()? {
            Some(cursor.text(0))
        } else {
            None
        }
    };
    let mut reset = cursor.is_none();
    let mut path = match &cursor {
        Some(cursor) => graph_path(cursor)?.to_owned(),
        None => initial.clone(),
    };
    let mut recovered = false;
    loop {
        if cancelled() {
            return Err("Microsoft mail sync stopped.".into());
        }
        let page = match graph.get(&path) {
            Ok(page) => page,
            Err(error) if matches!(error.0, 404 | 410) && cursor.is_some() && !recovered => {
                path = initial.clone();
                reset = true;
                recovered = true;
                continue;
            }
            Err(error) => return Err(error.to_string()),
        };
        let next = page["@odata.nextLink"].as_str();
        let checkpoint = match next {
            Some(next) => next,
            None => field(&page, "@odata.deltaLink")?,
        };
        let path_next = graph_path(checkpoint)?;
        let messages = entries(&page)?;
        db.transaction(|| {
            if reset {
                clear_folder(db, account, folder)?;
            }
            apply_page(db, account, folder, messages)?;
            let save = db.prepare(
                c"INSERT OR REPLACE INTO folder_state(account,folder,cursor) VALUES (?1,?2,?3)",
            )?;
            save.bind(1, account)?;
            save.bind(2, folder)?;
            save.bind(3, checkpoint)?;
            save.run()
        })?;
        if !messages.is_empty() {
            progress(messages.len());
        }
        if next.is_none() {
            break;
        }
        path = path_next.to_owned();
        reset = false;
    }
    Ok(())
}

fn clear_folder(db: &Database, account: &str, folder: &str) -> Result<()> {
    let remove = db.prepare(c"DELETE FROM message WHERE account=?1 AND folder=?2")?;
    remove.bind(1, account)?;
    remove.bind(2, folder)?;
    remove.run()
}

fn apply_page(db: &Database, account: &str, folder: &str, messages: &[Value]) -> Result<()> {
    let remove = db.prepare(c"DELETE FROM message WHERE account=?1 AND folder=?2 AND id=?3")?;
    let write = db.prepare(c"INSERT OR REPLACE INTO message VALUES (?1,?3,?2,?4,?5,?6,?7,?8,?9,CAST(?10 AS REAL),?11,?12)")?;
    for statement in [&remove, &write] {
        statement.bind(1, account)?;
        statement.bind(2, folder)?;
    }
    for message in messages {
        let id = field(message, "id")?;
        if !message["@removed"].is_null() {
            remove.bind(3, id)?;
            remove.run()?;
            continue;
        }
        let received = ["receivedDateTime", "sentDateTime", "createdDateTime"]
            .iter()
            .find_map(|field| message[field].as_str().and_then(utc_date))
            .unwrap_or_default()
            .to_string();
        let from = if message["from"].is_null() {
            &message["sender"]
        } else {
            &message["from"]
        };
        let sender = mailbox(from);
        let recipients = mailboxes(&message["toRecipients"]);
        let cc = mailboxes(&message["ccRecipients"]);
        let body = message["body"]["content"].as_str().unwrap_or_default();
        let text;
        let body = if message["body"]["contentType"]
            .as_str()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("html"))
        {
            text = gmail::html_to_text(body);
            &text
        } else {
            body
        };
        for (index, value) in [
            id,
            message["webLink"].as_str().unwrap_or_default(),
            message["internetMessageId"].as_str().unwrap_or_default(),
            message["subject"].as_str().unwrap_or_default(),
            &sender,
            &recipients,
            &cc,
            &received,
        ]
        .into_iter()
        .enumerate()
        {
            write.bind(index as i32 + 3, value)?;
        }
        write.bind_boolean(
            11,
            Some(message["hasAttachments"].as_bool().unwrap_or(false)),
        )?;
        write.bind(12, body)?;
        write.run()?;
    }
    Ok(())
}

fn mailbox(value: &Value) -> String {
    let email = &value["emailAddress"];
    let name = email["name"]
        .as_str()
        .unwrap_or_default()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let address = email["address"].as_str().unwrap_or_default();
    if name.is_empty() {
        address.to_owned()
    } else if address.is_empty() {
        name
    } else {
        format!("\"{name}\" <{address}>")
    }
}

fn mailboxes(value: &Value) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(mailbox)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn utc_date(value: &str) -> Option<f64> {
    gmail::local_date(&utc_millis(value)?.to_string()).ok()
}

pub(crate) fn utc_millis(value: &str) -> Option<u64> {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::SystemTimeToFileTime,
    };
    let digits = |range: std::ops::Range<usize>| value.get(range)?.parse::<u16>().ok();
    if !value.ends_with('Z') && !value.ends_with("+00:00") {
        return None;
    }
    let time = SYSTEMTIME {
        wYear: digits(0..4)?,
        wMonth: digits(5..7)?,
        wDay: digits(8..10)?,
        wHour: digits(11..13)?,
        wMinute: digits(14..16)?,
        wSecond: digits(17..19)?,
        ..Default::default()
    };
    let mut filetime = FILETIME::default();
    unsafe {
        SystemTimeToFileTime(&time, &mut filetime).ok()?;
    }
    let ticks = (u64::from(filetime.dwHighDateTime) << 32) | u64::from(filetime.dwLowDateTime);
    Some(ticks.checked_sub(116_444_736_000_000_000)? / 10_000)
}

fn count(db: &Database, account: &str) -> Result<u64> {
    let row = db.prepare(c"SELECT count(*) FROM message WHERE account=?1")?;
    row.bind(1, account)?;
    row.next()?;
    row.text(0)
        .parse()
        .map_err(|_| "Could not count Microsoft messages.".into())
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

fn outlook_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_control() || c == '\\') {
        return false;
    }
    [
        "https://outlook.office.com/",
        "https://outlook.office365.com/",
        "https://outlook.live.com/",
    ]
    .iter()
    .any(|prefix| url.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn delta_deletion_does_not_remove_message_moved_to_another_folder() -> Result<()> {
        let db = Database::connect(Path::new(":memory:"), true)?;
        db.execute(SCHEMA)?;
        let message = serde_json::json!({"id":"msg","subject":"Résumé", "receivedDateTime":"2025-01-04T12:15:00Z",
            "webLink":"https://outlook.office.com/owa/","body":{"contentType":"text","content":"Fórmula especial"},
            "hasAttachments":true,"from":{"emailAddress":{"name":"Jane, Doe","address":"jane@example.com"}}});
        apply_page(&db, "test", "inbox", std::slice::from_ref(&message))?;
        apply_page(&db, "test", "archive", std::slice::from_ref(&message))?;
        apply_page(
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
