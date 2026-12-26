use crate::{
    config,
    gmail_auth::{self, Account, Api, Result, decode_base64, required},
    http::{HttpError, escape},
    mail_filter::{self, Attachments, Field, Query},
    mail_index::Search,
    outlook::{self, Message, Preview, PreviewContact},
    sqlite::{Database, Statement},
};
use serde_json::Value;
use std::{collections::HashSet, path::Path, sync::RwLock};

static ACCOUNT_FILES: RwLock<()> = RwLock::new(());
use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::{
        Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
        Variant::SystemTimeToVariantTime,
    },
};

pub use gmail_auth::connected;

const SCHEMA: &std::ffi::CStr = c"
PRAGMA journal_mode=WAL;
PRAGMA secure_delete=ON;
CREATE TABLE IF NOT EXISTS gmail_state (account TEXT PRIMARY KEY, history TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS gmail_message (
    account TEXT NOT NULL, id TEXT NOT NULL, thread TEXT NOT NULL,
    subject TEXT NOT NULL, sender TEXT NOT NULL, recipient TEXT NOT NULL, cc TEXT NOT NULL,
    received REAL NOT NULL, attachments INTEGER NOT NULL, body TEXT NOT NULL,
    internet_id TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (account, id)
);
CREATE TABLE IF NOT EXISTS gmail_retry (
    account TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (account, id)
);
CREATE INDEX IF NOT EXISTS gmail_date ON gmail_message(account, received DESC);
";

fn database(write: bool) -> Result<Database> {
    let path = config::data_directory()?.join(crate::storage_info::IndexSource::Gmail.filename());
    let db = Database::connect(&path, write)?;
    if write {
        db.execute(SCHEMA)?;
        let columns = db.prepare(c"PRAGMA table_info(gmail_message)")?;
        let mut has_internet_id = false;
        while columns.next()? {
            has_internet_id |= columns.text(1) == "internet_id";
        }
        drop(columns);
        if !has_internet_id {
            db.execute(
                c"ALTER TABLE gmail_message ADD COLUMN internet_id TEXT NOT NULL DEFAULT ''",
            )?;
        }
    }
    Ok(db)
}

pub fn connect(owner: isize, client: &Path) -> Result<String> {
    let (account, _) = gmail_auth::authorize(owner, client)?;
    let _guard = ACCOUNT_FILES.write().map_err(|e| e.to_string())?;
    account.save()?;
    // A replacement may be a different identity. Keep only the active account's data.
    let db = database(true)?;
    let remove = db.prepare(c"DELETE FROM gmail_message WHERE account <> ?1")?;
    remove.bind(1, &account.email)?;
    remove.run()?;
    let remove = db.prepare(c"DELETE FROM gmail_retry WHERE account <> ?1")?;
    remove.bind(1, &account.email)?;
    remove.run()?;
    let remove = db.prepare(c"DELETE FROM gmail_state WHERE account <> ?1")?;
    remove.bind(1, &account.email)?;
    remove.run()?;
    Ok(account.email)
}

pub fn disconnect() -> Result<()> {
    let _guard = ACCOUNT_FILES.write().map_err(|e| e.to_string())?;
    let dir = config::data_directory()?;
    let account_files = ["gmail-account.bin", "gmail-account.tmp"].map(str::to_owned);
    let index_files = crate::storage_info::IndexSource::Gmail.database_files();
    for name in account_files.into_iter().chain(index_files) {
        match std::fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Could not clear local Gmail data. {error}")),
        }
    }
    Ok(())
}

pub fn status() -> String {
    let Ok(_guard) = ACCOUNT_FILES.try_read() else {
        return "Updating Gmail connection…".into();
    };
    if !connected() {
        return "Gmail is disconnected.".into();
    }
    let Ok(account) = Account::load() else {
        return "Gmail sign-in could not be read. Connect again.".into();
    };
    let count = database(false).and_then(|db| count(&db, &account.email));
    match count {
        Ok(count) => format!("{} · {count} Gmail messages indexed", account.email),
        Err(_) => format!("{} · Waiting for the first sync", account.email),
    }
}

fn count(db: &Database, account: &str) -> Result<u64> {
    let query = db.prepare(c"SELECT count(*) FROM gmail_message WHERE account=?1")?;
    query.bind(1, account)?;
    query.next()?;
    query
        .text(0)
        .parse()
        .map_err(|_| "Could not count Gmail messages.".into())
}

/// The one Gmail operation a sync needs, so it can run against a stand-in in tests.
pub(crate) trait Service {
    fn get(&self, path: &str) -> std::result::Result<Value, HttpError>;

    /// Gmail's epoch milliseconds as local time.
    fn date(&self, millis: &str) -> Result<f64> {
        local_date(millis)
    }
}

impl Service for Api {
    fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
        Api::get(self, path)
    }
}

pub fn sync(cancelled: impl Fn() -> bool, progress: impl Fn(usize)) -> Result<String> {
    progress(0);
    let account = Account::load()?;
    let api = Api::new(account.access()?, || Account::load()?.access())?;
    let db = database(true)?;
    let unread = sync_index(&api, &db, &account.email, &cancelled, &progress)?;
    let mut status = format!(
        "{} · {} Gmail messages indexed",
        account.email,
        count(&db, &account.email)?
    );
    if unread > 0 {
        status.push_str(&format!(" · {unread} could not be read, will retry"));
    }
    Ok(status)
}

/// Messages fetched between two writes. The database is not locked while fetching.
const BATCH: usize = 40;
/// This many network or server failures in a row mean the service is down.
const OUTAGE: usize = 5;

struct Row {
    thread: String,
    subject: String,
    sender: String,
    recipient: String,
    cc: String,
    date: String,
    body: String,
    attachments: bool,
    internet_id: String,
}

enum Fetched {
    Store(Box<Row>),
    Remove,
    /// This message failed; the others can still be indexed.
    Retry,
}

enum FetchError {
    Service(HttpError),
    Message,
}

impl From<HttpError> for FetchError {
    fn from(error: HttpError) -> Self {
        Self::Service(error)
    }
}

impl From<String> for FetchError {
    fn from(_: String) -> Self {
        Self::Message
    }
}

/// Brings the local index up to date and returns how many messages could not be read.
fn sync_index(
    api: &dyn Service,
    db: &Database,
    account: &str,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(usize),
) -> Result<usize> {
    let cursor = {
        let query = db.prepare(c"SELECT history FROM gmail_state WHERE account=?1")?;
        query.bind(1, account)?;
        if query.next()? {
            Some(query.text(0))
        } else {
            None
        }
    };
    let (mut ids, deleted, checkpoint, all) = match cursor {
        Some(cursor) => match changes(api, &cursor, cancelled)? {
            Some((ids, deleted, checkpoint)) => {
                (ids.into_iter().collect(), deleted, checkpoint, false)
            }
            None => full_list(api, cancelled)?,
        },
        None => full_list(api, cancelled)?,
    };

    let absent = if all {
        let listed: HashSet<_> = ids.iter().collect();
        let mut absent = stored_ids(
            db,
            c"SELECT id FROM gmail_message WHERE account=?1",
            account,
        )?;
        let indexed: HashSet<String> = absent.iter().cloned().collect();
        absent.retain(|id| !listed.contains(id));
        ids.retain(|id| !indexed.contains(id));
        absent
    } else {
        Vec::new()
    };
    db.transaction(|| {
        for id in absent.iter().chain(&deleted) {
            delete_message(db, account, id)?;
            clear_retry(db, account, id)?;
        }
        Ok(())
    })?;

    // Earlier failures go last, so they never hold back new mail.
    let queued: HashSet<String> = ids.iter().cloned().collect();
    let fresh = ids.len();
    ids.extend(
        stored_ids(db, c"SELECT id FROM gmail_retry WHERE account=?1", account)?
            .into_iter()
            .filter(|id| !queued.contains(id)),
    );

    let (mut processed, mut unread, mut failing) = (0, 0, 0);
    for (number, batch) in ids.chunks(BATCH).enumerate() {
        let mut fetched = Vec::with_capacity(batch.len());
        let mut stopped = None;
        for (position, id) in batch.iter().enumerate() {
            ensure_active(cancelled)?;
            let outcome = match fetch_message(api, id) {
                Ok(outcome) => {
                    failing = 0;
                    outcome
                }
                // Sign-in, permission and quota problems affect every message.
                Err(FetchError::Service(error)) if matches!(error.0, 401 | 403 | 429) => {
                    stopped = Some(error.to_string());
                    break;
                }
                Err(FetchError::Service(error)) => {
                    let new = number * BATCH + position < fresh;
                    if new && (error.0 == 0 || error.0 >= 500) {
                        failing += 1;
                        if failing == OUTAGE {
                            stopped = Some(error.to_string());
                            break;
                        }
                    }
                    Fetched::Retry
                }
                Err(FetchError::Message) => Fetched::Retry,
            };
            fetched.push((id.as_str(), outcome));
        }
        db.transaction(|| {
            for (id, outcome) in &fetched {
                match outcome {
                    Fetched::Store(row) => {
                        store_message(db, account, id, row)?;
                        clear_retry(db, account, id)?;
                        processed += 1;
                    }
                    Fetched::Remove => {
                        delete_message(db, account, id)?;
                        clear_retry(db, account, id)?;
                    }
                    Fetched::Retry => {
                        add_retry(db, account, id)?;
                        unread += 1;
                    }
                }
            }
            Ok(())
        })?;
        if let Some(error) = stopped {
            return Err(error);
        }
        progress(processed);
    }

    ensure_active(cancelled)?;
    db.transaction(|| {
        let save =
            db.prepare(c"INSERT OR REPLACE INTO gmail_state (account,history) VALUES (?1,?2)")?;
        save.bind(1, account)?;
        save.bind(2, &checkpoint)?;
        save.run()?;
        crate::storage_info::record_sync(db)
    })?;
    Ok(unread)
}

fn fetch_message(api: &dyn Service, id: &str) -> std::result::Result<Fetched, FetchError> {
    let message = api.get(&format!(
        "/messages/{}?format=full&fields=id,threadId,labelIds,internalDate,payload,snippet",
        escape(id)
    ));
    let message = match message {
        Ok(message) => message,
        Err(error) if error.0 == 404 => return Ok(Fetched::Remove),
        Err(error) => return Err(error.into()),
    };
    if message["labelIds"].as_array().is_some_and(|labels| {
        labels
            .iter()
            .any(|label| matches!(label.as_str(), Some("SPAM" | "TRASH")))
    }) {
        return Ok(Fetched::Remove);
    }
    let payload = &message["payload"];
    let (body, attachments) = body_text(api, id, payload)?;
    Ok(Fetched::Store(Box::new(Row {
        thread: required(&message, "threadId")?.to_owned(),
        subject: decode_header(header(payload, "Subject")),
        sender: header(payload, "From").to_owned(),
        recipient: header(payload, "To").to_owned(),
        cc: header(payload, "Cc").to_owned(),
        date: api.date(required(&message, "internalDate")?)?.to_string(),
        body,
        attachments,
        internet_id: header(payload, "Message-ID").to_owned(),
    })))
}

fn stored_ids(db: &Database, sql: &std::ffi::CStr, account: &str) -> Result<Vec<String>> {
    let query = db.prepare(sql)?;
    query.bind(1, account)?;
    let mut ids = Vec::new();
    while query.next()? {
        ids.push(query.text(0));
    }
    Ok(ids)
}

fn run_for(db: &Database, sql: &std::ffi::CStr, account: &str, id: &str) -> Result<()> {
    let statement = db.prepare(sql)?;
    statement.bind(1, account)?;
    statement.bind(2, id)?;
    statement.run()
}

fn delete_message(db: &Database, account: &str, id: &str) -> Result<()> {
    let sql = c"DELETE FROM gmail_message WHERE account=?1 AND id=?2";
    run_for(db, sql, account, id)
}

fn add_retry(db: &Database, account: &str, id: &str) -> Result<()> {
    let sql = c"INSERT OR IGNORE INTO gmail_retry (account,id) VALUES (?1,?2)";
    run_for(db, sql, account, id)
}

fn clear_retry(db: &Database, account: &str, id: &str) -> Result<()> {
    let sql = c"DELETE FROM gmail_retry WHERE account=?1 AND id=?2";
    run_for(db, sql, account, id)
}

fn store_message(db: &Database, account: &str, id: &str, row: &Row) -> Result<()> {
    let write = db.prepare(
        c"INSERT OR REPLACE INTO gmail_message
        (account,id,thread,subject,sender,recipient,cc,received,attachments,body,internet_id)
        VALUES (?1,?2,?3,?4,?5,?6,?7,CAST(?8 AS REAL),?9,?10,?11)",
    )?;
    for (position, value) in [
        account,
        id,
        &row.thread,
        &row.subject,
        &row.sender,
        &row.recipient,
        &row.cc,
        &row.date,
    ]
    .into_iter()
    .enumerate()
    {
        write.bind(position as i32 + 1, value)?;
    }
    write.bind_boolean(9, Some(row.attachments))?;
    write.bind(10, &row.body)?;
    write.bind(11, &row.internet_id)?;
    write.run()
}

type SyncChanges = (HashSet<String>, HashSet<String>, String);

fn full_list(
    api: &dyn Service,
    cancelled: impl Fn() -> bool,
) -> Result<(Vec<String>, HashSet<String>, String, bool)> {
    let profile = api.get("/profile").map_err(|e| e.to_string())?;
    let checkpoint = required(&profile, "historyId")?.to_owned();
    let mut ids = Vec::new();
    let mut page_token = String::new();
    loop {
        ensure_active(&cancelled)?;
        let page = api
            .get(&paged_path(
                "/messages?maxResults=500&fields=messages(id),nextPageToken",
                &page_token,
            ))
            .map_err(|e| e.to_string())?;
        for entry in array(&page["messages"]) {
            ids.push(required(entry, "id")?.to_owned());
        }
        let Some(next) = page["nextPageToken"].as_str() else {
            break;
        };
        page_token = next.into();
    }
    Ok((ids, HashSet::new(), checkpoint, true))
}

fn changes(
    api: &dyn Service,
    cursor: &str,
    cancelled: impl Fn() -> bool,
) -> Result<Option<SyncChanges>> {
    let mut ids = HashSet::new();
    let mut deleted = HashSet::new();
    let mut page_token = String::new();
    loop {
        ensure_active(&cancelled)?;
        let path = format!("/history?startHistoryId={}&maxResults=500", escape(cursor));
        let page = match api.get(&paged_path(&path, &page_token)) {
            Ok(page) => page,
            Err(error) if error.0 == 404 => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        for history in array(&page["history"]) {
            for event in ["messagesAdded", "labelsAdded", "labelsRemoved"] {
                for entry in array(&history[event]) {
                    let message = required(&entry["message"], "id")?.to_owned();
                    let affects_index = event == "messagesAdded"
                        || array(&entry["labelIds"])
                            .iter()
                            .any(|label| matches!(label.as_str(), Some("SPAM" | "TRASH")));
                    if affects_index {
                        ids.insert(message);
                    }
                }
            }
            for entry in array(&history["messagesDeleted"]) {
                deleted.insert(required(&entry["message"], "id")?.to_owned());
            }
        }
        let Some(next) = page["nextPageToken"].as_str() else {
            ids.retain(|id| !deleted.contains(id));
            return Ok(Some((ids, deleted, required(&page, "historyId")?.into())));
        };
        page_token = next.into();
    }
}

fn paged_path(path: &str, page_token: &str) -> String {
    if page_token.is_empty() {
        path.to_owned()
    } else {
        format!("{path}&pageToken={}", escape(page_token))
    }
}

fn ensure_active(cancelled: impl Fn() -> bool) -> Result<()> {
    if cancelled() {
        Err("Gmail sync stopped.".into())
    } else {
        Ok(())
    }
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn header<'a>(part: &'a Value, name: &str) -> &'a str {
    array(&part["headers"])
        .iter()
        .find(|h| {
            h["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .and_then(|h| h["value"].as_str())
        .unwrap_or_default()
}

pub(crate) fn local_date(millis: &str) -> Result<f64> {
    let ticks = millis
        .parse::<u64>()
        .ok()
        .and_then(|millis| millis.checked_mul(10_000))
        .and_then(|ticks| ticks.checked_add(116_444_736_000_000_000))
        .ok_or("Invalid Gmail date.")?;
    let utc = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc_date = SYSTEMTIME::default();
    let mut date = SYSTEMTIME::default();
    let mut serial = 0.0;
    unsafe {
        FileTimeToSystemTime(&utc, &mut utc_date).map_err(|e| e.to_string())?;
        SystemTimeToTzSpecificLocalTimeEx(None, &utc_date, &mut date).map_err(|e| e.to_string())?;
        if SystemTimeToVariantTime(&date, &mut serial) == 0 {
            return Err("Invalid Gmail date.".into());
        }
    }
    Ok(serial)
}

fn body_text(
    api: &dyn Service,
    id: &str,
    payload: &Value,
) -> std::result::Result<(String, bool), HttpError> {
    let (mut plain, mut html, mut attachments) = (Vec::new(), Vec::new(), false);
    let mut parts = vec![payload];
    while let Some(part) = parts.pop() {
        let disposition = header(part, "Content-Disposition")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if part["filename"]
            .as_str()
            .is_some_and(|name| !name.is_empty())
            || disposition.eq_ignore_ascii_case("attachment")
        {
            attachments = true;
            continue;
        }
        let body = &part["body"];
        let text = match part["mimeType"].as_str() {
            Some("text/plain") => &mut plain,
            Some("text/html") => &mut html,
            _ => {
                parts.extend(array(&part["parts"]).iter().rev());
                continue;
            }
        };
        let data;
        let encoded = if let Some(encoded) = body["data"].as_str() {
            encoded
        } else if let Some(attachment) = body["attachmentId"].as_str() {
            data = api.get(&format!(
                "/messages/{}/attachments/{}",
                escape(id),
                escape(attachment)
            ))?;
            data["data"].as_str().unwrap_or("")
        } else {
            ""
        };
        if let Some(bytes) = decode_base64(encoded) {
            let content_type = header(part, "Content-Type").to_ascii_lowercase();
            let charset = content_type.split(';').skip(1).find_map(|parameter| {
                parameter
                    .trim()
                    .strip_prefix("charset=")
                    .map(|value| value.trim_matches('"'))
            });
            text.push(decode_text(bytes, charset));
        }
    }
    let body = if plain.iter().any(|part| !part.trim().is_empty()) {
        plain.join("\n")
    } else {
        html.iter()
            .map(|value| html_to_text(value))
            .collect::<Vec<_>>()
            .join("\n")
    };
    Ok((body, attachments))
}

fn decode_header(value: &str) -> String {
    let mut result = String::new();
    let mut remaining = value;
    let mut previous_encoded = false;
    while let Some((before, encoded)) = remaining.split_once("=?") {
        let Some((charset, word)) = encoded.split_once('?') else {
            break;
        };
        let Some((encoding, word)) = word.split_once('?') else {
            break;
        };
        let Some((word, after)) = word.split_once("?=") else {
            break;
        };
        let bytes = if encoding.eq_ignore_ascii_case("B") {
            decode_base64(word)
        } else if encoding.eq_ignore_ascii_case("Q") {
            let quoted = word
                .replace('%', "%25")
                .replace('+', "%2B")
                .replace('_', "+")
                .replace('=', "%");
            crate::http::unescape_bytes(&quoted)
        } else {
            None
        };
        if let Some(bytes) = bytes {
            if !previous_encoded || !before.trim().is_empty() {
                result.push_str(before);
            }
            result.push_str(&decode_text(bytes, Some(&charset.to_ascii_lowercase())));
            previous_encoded = true;
        } else {
            result.push_str(before);
            result.push_str(&value[value.len() - encoded.len() - 2..value.len() - after.len()]);
            previous_encoded = false;
        }
        remaining = after;
    }
    result.push_str(remaining);
    result
}

fn decode_text(bytes: Vec<u8>, charset: Option<&str>) -> String {
    use windows::Win32::Globalization::{MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    let code_page = match charset {
        Some("iso-8859-1" | "latin1") => 28591,
        Some("windows-1252") => 1252,
        Some("iso-8859-15" | "latin9") => 28605,
        _ => return String::from_utf8_lossy(&bytes).into_owned(),
    };
    unsafe {
        let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
        let size = MultiByteToWideChar(code_page, flags, &bytes, None);
        if size <= 0 {
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        let mut wide = vec![0; size as usize];
        MultiByteToWideChar(code_page, flags, &bytes, Some(&mut wide));
        String::from_utf16_lossy(&wide)
    }
}

pub(crate) fn html_to_text(html: &str) -> String {
    let mut output = String::new();
    let mut rest = html;
    let mut skip = None;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("<!--")
            && let Some((_, remaining)) = after.split_once("-->")
        {
            rest = remaining;
            continue;
        }
        if let Some(after) = rest.strip_prefix('<')
            && after.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?'))
            && let Some(end) = tag_end(after)
        {
            let name = after[..end]
                .split_ascii_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .to_ascii_lowercase();
            match name.as_str() {
                "head" | "style" | "script" => skip = Some(name),
                "/head" | "/style" | "/script" if skip.as_deref() == Some(&name[1..]) => {
                    skip = None
                }
                "br" | "/p" | "/div" | "/tr" | "/li" if skip.is_none() => output.push('\n'),
                _ => {}
            }
            rest = &after[end + 1..];
            continue;
        }
        if skip.is_none()
            && let Some(after) = rest.strip_prefix('&')
            && let Some((letter, length)) = entity(after)
        {
            output.push(letter);
            rest = &after[length..];
            continue;
        }
        let Some(character) = rest.chars().next() else {
            break;
        };
        if skip.is_none() {
            output.push(character);
        }
        rest = &rest[character.len_utf8()..];
    }
    output
}

/// The position of the `>` that closes a tag, ignoring any inside a quoted attribute value.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    let mut after_equals = false;
    for (index, byte) in tag.bytes().enumerate() {
        match quote {
            Some(open) if byte == open => quote = None,
            Some(_) => {}
            None if byte == b'>' => return Some(index),
            None if after_equals && matches!(byte, b'"' | b'\'') => quote = Some(byte),
            None => {}
        }
        if !byte.is_ascii_whitespace() {
            after_equals = byte == b'=';
        }
    }
    // An unterminated quote must not swallow the rest of the message.
    tag.find('>')
}

/// Decodes the character reference that follows `&`, returning it with the bytes consumed.
fn entity(text: &str) -> Option<(char, usize)> {
    // `;` is ASCII, so this position is always a character boundary.
    let end = text.bytes().take(16).position(|byte| byte == b';')?;
    let letter = match &text[..end] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        name => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    };
    Some((letter, end + 1))
}

pub fn search(query: &Query, cancelled: impl Fn() -> bool) -> Result<Search> {
    let _guard = ACCOUNT_FILES.read().map_err(|e| e.to_string())?;
    let account = Account::load()?;
    let db = database(false)?;
    search_index(&db, &account.email, query, cancelled)
}

fn search_index(
    db: &Database,
    account: &str,
    query: &Query,
    cancelled: impl Fn() -> bool,
) -> Result<Search> {
    let statement = db.prepare(c"SELECT id, subject, sender, recipient, cc, received, attachments, body
        FROM gmail_message WHERE account=?1 AND received>=CAST(?2 AS REAL) AND received<=CAST(?3 AS REAL)
        AND (?4='' OR attachments=CAST(?4 AS INTEGER)) ORDER BY received DESC")?;
    statement.bind(1, account)?;
    filter_cloud_index(
        &statement,
        account,
        &format!("gmail:{account}"),
        count(db, account)?,
        query,
        cancelled,
    )
}

pub(crate) fn filter_cloud_index(
    statement: &Statement<'_>,
    account_label: &str,
    store_id: &str,
    count: u64,
    query: &Query,
    cancelled: impl Fn() -> bool,
) -> Result<Search> {
    let bounds = query
        .filters
        .received
        .bounds()
        .unwrap_or((0.0, 3_000_000.0));
    let attachment = match query.filters.attachments {
        Attachments::Either => "",
        Attachments::With => "1",
        Attachments::Without => "0",
    };
    statement.bind(2, &bounds.0.to_string())?;
    statement.bind(3, &bounds.1.to_string())?;
    statement.bind(4, attachment)?;
    let terms = query.terms();
    let metadata = query.metadata_terms();
    let mut messages = Vec::new();
    let mut capped = false;
    while !cancelled() && statement.next()? {
        let subject = statement.text(1);
        let from = statement.text(2);
        let sender = decode_header(&from);
        if metadata.has_filters()
            && !metadata.matches(
                &subject,
                &sender,
                &decode_header(&statement.text(3)),
                &decode_header(&statement.text(4)),
            )
        {
            continue;
        }
        let matches = match query.filters.field {
            Field::Body => {
                mail_filter::metadata_matches(&terms, Field::Subject, &statement.text(7), "")
            }
            Field::Anywhere => {
                mail_filter::metadata_matches(&terms, Field::Anywhere, &subject, &sender)
                    || mail_filter::matches_across_fields(
                        &terms,
                        &[&subject, &sender, &statement.text(7)],
                    )
            }
            field => mail_filter::metadata_matches(&terms, field, &subject, &sender),
        };
        if matches {
            if messages.len() == outlook::LIMIT {
                capped = true;
                break;
            }
            messages.push(
                Message::from_index(
                    statement.text(0),
                    subject,
                    contact(&from).name,
                    statement.text(5).parse().unwrap_or_default(),
                    account_label.to_owned(),
                    store_id.to_owned(),
                )
                .with_attachments(Some(statement.text(6) == "1")),
            );
        }
    }
    Ok(Search {
        messages,
        count,
        capped,
    })
}

pub fn is_gmail(message: &Message) -> bool {
    message.store_id.starts_with("gmail:")
}

pub(crate) fn contact(value: &str) -> PreviewContact {
    let clean = |name: &str| name.trim().trim_matches('"').replace("\\\"", "\"");
    if let Some((name, address)) = value
        .trim()
        .strip_suffix('>')
        .and_then(|value| value.rsplit_once('<'))
    {
        let address = address.trim();
        let name = decode_header(&clean(name));
        return PreviewContact {
            name: if name.is_empty() {
                address.into()
            } else {
                name
            },
            address: Some(address.into()),
        };
    }
    let name = decode_header(&clean(value));
    let address = (name.contains('@') && !name.contains(char::is_whitespace)).then(|| name.clone());
    PreviewContact { name, address }
}

pub(crate) fn contacts(value: &str) -> Vec<PreviewContact> {
    let (mut quoted, mut escaped, mut start) = (false, false, 0);
    let mut contacts = Vec::new();
    for (index, character) in value.char_indices() {
        match character {
            '"' if !escaped => quoted = !quoted,
            ',' if !quoted => {
                if !value[start..index].trim().is_empty() {
                    contacts.push(contact(&value[start..index]));
                }
                start = index + 1;
            }
            _ => {}
        }
        escaped = !escaped && character == '\\';
    }
    if !value[start..].trim().is_empty() {
        contacts.push(contact(&value[start..]));
    }
    contacts
}

pub fn preview(message: &Message) -> Result<Preview> {
    let _guard = ACCOUNT_FILES.read().map_err(|e| e.to_string())?;
    let db = database(false)?;
    let row = db.prepare(
        c"SELECT subject,sender,recipient,cc,body FROM gmail_message WHERE account=?1 AND id=?2",
    )?;
    row.bind(1, &message.inbox)?;
    row.bind(2, &message.entry_id)?;
    if !row.next()? {
        return Err("The Gmail message is no longer indexed.".into());
    }
    Ok(Preview {
        subject: row.text(0),
        sender: contact(&row.text(1)),
        recipients: contacts(&row.text(2)),
        cc: contacts(&row.text(3)),
        body: row.text(4),
    })
}

pub fn open_info(message: &Message) -> Result<(String, String)> {
    let _guard = ACCOUNT_FILES
        .try_read()
        .map_err(|_| "Gmail connection is changing.")?;
    let db = database(false)?;
    let row = db.prepare(c"SELECT thread FROM gmail_message WHERE account=?1 AND id=?2")?;
    row.bind(1, &message.inbox)?;
    row.bind(2, &message.entry_id)?;
    if !row.next()? {
        return Err("The Gmail message is no longer indexed.".into());
    }
    let url = format!(
        "https://mail.google.com/mail/?authuser={}#all/{}",
        escape(&message.inbox),
        escape(&row.text(0))
    );
    let internet_id = (|| {
        let row =
            db.prepare(c"SELECT internet_id FROM gmail_message WHERE account=?1 AND id=?2")?;
        row.bind(1, &message.inbox)?;
        row.bind(2, &message.entry_id)?;
        Ok::<_, String>(if row.next()? {
            row.text(0)
        } else {
            String::new()
        })
    })()
    .unwrap_or_default();
    Ok((url, internet_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_search_reuses_outlook_filters() -> Result<()> {
        let db = Database::connect(Path::new(":memory:"), true)?;
        db.execute(SCHEMA)?;
        db.execute(c"INSERT INTO gmail_message (account,id,thread,subject,sender,recipient,cc,received,attachments,body) VALUES
            ('demo@example.com','one','thread','Status','Luis Pérez <luis@example.com>',
            'Jane <jane@example.com>','Bob <bob@example.com>',45661.5,1,'A note about Fórmula especial'),
            ('demo@example.com','two','thread','Status','Luis Pérez <luis@example.com>',
            'Jane <jane@example.com>','Bob <bob@example.com>',45661.6,0,'A note about Fórmula especial'),
            ('other@example.com','three','thread','Status','Luis Pérez <luis@example.com>',
            'Jane <jane@example.com>','Bob <bob@example.com>',45661.5,1,'A note about Fórmula especial');")?;
        let query = Query::parse(
            "from:luis to:jane cc:bob subject:status date:2025-01-04 \"formula especial\" in the body with attachments",
        );
        let found = search_index(&db, "demo@example.com", &query, || false)?;
        assert_eq!(found.count, 2);
        assert_eq!(found.messages.len(), 1);
        assert_eq!(found.messages[0].entry_id, "one");
        assert_eq!(found.messages[0].sender, "Luis Pérez");
        Ok(())
    }
    #[test]
    fn gmail_contacts_and_plain_html() {
        let people = contacts(r#""Doe, Jane" <jane@example.com>, second@example.com"#);
        assert_eq!(people.len(), 2);
        assert_eq!(people[0].name, "Doe, Jane");
        assert_eq!(people[1].address.as_deref(), Some("second@example.com"));
        assert_eq!(
            decode_header("=?UTF-8?B?SsO2aG4=?= =?ISO-8859-1?Q?_P=E9rez?="),
            "Jöhn Pérez"
        );
        let encoded = contacts("=?UTF-8?Q?Doe=2C_Jane?= <jane@example.com>, second@example.com");
        assert_eq!(encoded.len(), 2);
        assert_eq!(encoded[0].name, "Doe, Jane");
        assert_eq!(
            html_to_text("<head><style>.x {}</style></head><p>café &amp; té<br>fin</p>"),
            "café & té\nfin\n"
        );
    }

    #[test]
    fn html_keeps_quoted_angle_brackets_and_decodes_next_to_accents() {
        assert_eq!(html_to_text(r#"<p title="a>b">x</p>"#), "x\n");
        assert_eq!(html_to_text("<!-- a > b -->ok"), "ok");
        // The accented letter straddles the sixteenth byte after `&`.
        assert_eq!(html_to_text("&amp;01234567890á"), "&01234567890á");
        assert_eq!(
            html_to_text("a < b &#233; &#xE9; &unknown; &"),
            "a < b é é &unknown; &"
        );
        assert_eq!(html_to_text("<a href=x title=it's>link</a>"), "link");
        assert_eq!(html_to_text(r#"<a x="unterminated>text"#), "text");
        assert_eq!(html_to_text("<style>p{}</style>shown"), "shown");
    }

    /// Answers each path from a table; unknown paths fail like a missing message.
    #[derive(Default)]
    struct Fake {
        replies: std::collections::HashMap<String, std::result::Result<Value, u32>>,
    }

    impl Fake {
        fn listing(ids: &[&str]) -> Self {
            let mut fake = Self::default();
            let messages: Vec<_> = ids
                .iter()
                .map(|id| serde_json::json!({ "id": id }))
                .collect();
            fake.reply("/profile", Ok(serde_json::json!({ "historyId": "7" })));
            fake.reply(
                "/messages?maxResults=500&fields=messages(id),nextPageToken",
                Ok(serde_json::json!({ "messages": messages })),
            );
            fake
        }

        fn reply(&mut self, path: &str, reply: std::result::Result<Value, u32>) {
            self.replies.insert(path.into(), reply);
        }

        fn message(&mut self, id: &str, reply: std::result::Result<Value, u32>) {
            self.reply(
                &format!(
                    "/messages/{id}?format=full&fields=id,threadId,labelIds,internalDate,payload,snippet"
                ),
                reply,
            );
        }
    }

    impl Service for Fake {
        fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
            self.replies
                .get(path)
                .cloned()
                .unwrap_or(Err(404))
                .map_err(HttpError::status)
        }

        fn date(&self, _: &str) -> Result<f64> {
            Ok(45_000.0)
        }
    }

    fn mail(id: &str) -> Value {
        serde_json::json!({
            "id": id, "threadId": "t", "internalDate": "1700000000000",
            "payload": { "headers": [{ "name": "Subject", "value": id }] }
        })
    }

    fn test_database(name: &str) -> (Database, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("indexer-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Database::connect(&path, true).unwrap();
        db.execute(SCHEMA).unwrap();
        (db, path)
    }

    fn indexed(db: &Database, table: &std::ffi::CStr) -> Vec<String> {
        stored_ids(db, table, "me").unwrap()
    }

    const MESSAGES: &std::ffi::CStr = c"SELECT id FROM gmail_message WHERE account=?1 ORDER BY id";
    const RETRIES: &std::ffi::CStr = c"SELECT id FROM gmail_retry WHERE account=?1 ORDER BY id";

    #[test]
    fn a_failing_message_is_retried_without_blocking_the_others() {
        let (db, path) = test_database("retry");
        let mut fake = Fake::listing(&["bad", "good"]);
        fake.message("bad", Err(400));
        fake.message("good", Ok(mail("good")));
        let unread = sync_index(&fake, &db, "me", &|| false, &|_| {}).unwrap();
        assert_eq!(unread, 1);
        assert_eq!(indexed(&db, MESSAGES), ["good"]);
        assert_eq!(indexed(&db, RETRIES), ["bad"]);

        // The next, incremental, sync has no changes but still asks for it again.
        fake.reply(
            "/history?startHistoryId=7&maxResults=500",
            Ok(serde_json::json!({ "historyId": "8" })),
        );
        fake.message("bad", Ok(mail("bad")));
        assert_eq!(sync_index(&fake, &db, "me", &|| false, &|_| {}).unwrap(), 0);
        assert_eq!(indexed(&db, MESSAGES), ["bad", "good"]);
        assert!(indexed(&db, RETRIES).is_empty());
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn outages_and_rejected_sign_in_stop_without_saving_the_checkpoint() {
        for (name, ids, status) in [
            ("outage", &["a", "b", "c", "d", "e"][..], 503),
            ("signin", &["a"][..], 401),
        ] {
            let (db, path) = test_database(name);
            let mut fake = Fake::listing(ids);
            for id in ids {
                fake.message(id, Err(status));
            }
            assert!(sync_index(&fake, &db, "me", &|| false, &|_| {}).is_err());
            let saved = db.prepare(c"SELECT history FROM gmail_state").unwrap();
            assert!(!saved.next().unwrap());
            drop(saved);
            drop(db);
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_full_sync_drops_mail_that_no_longer_exists_and_skips_indexed_mail() {
        let (db, path) = test_database("full");
        let mut fake = Fake::listing(&["kept", "old"]);
        fake.message("kept", Ok(mail("kept")));
        fake.message("old", Ok(mail("old")));
        sync_index(&fake, &db, "me", &|| false, &|_| {}).unwrap();
        db.execute(c"DELETE FROM gmail_state").unwrap();
        // `kept` would now fail if it were fetched again; `old` is no longer listed.
        let mut fake = Fake::listing(&["kept"]);
        fake.message("kept", Err(400));
        assert_eq!(sync_index(&fake, &db, "me", &|| false, &|_| {}).unwrap(), 0);
        assert_eq!(indexed(&db, MESSAGES), ["kept"]);
        drop(db);
        let _ = std::fs::remove_file(path);
    }
}
