//! The Gmail index: what is stored, how it is synced and how messages become text.

use crate::{
    matching,
    net::{HttpError, escape, unescape_bytes},
    oauth::{decode_base64, required},
    sqlite::Database,
};
use serde_json::Value;
use std::collections::HashSet;

pub type Result<T> = std::result::Result<T, String>;

pub const SCHEMA: &std::ffi::CStr = c"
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

/// The one Gmail operation a sync needs, so it can run against a stand-in in tests.
pub trait Service {
    fn get(&self, path: &str) -> std::result::Result<Value, HttpError>;

    /// Gmail's epoch milliseconds in the form the platform stores dates.
    fn date(&self, millis: &str) -> Result<f64>;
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
pub fn sync_index(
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
        save.run()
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

pub fn decode_header(value: &str) -> String {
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
            unescape_bytes(&quoted)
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

/// Single-byte Western charsets mail still uses; everything else is read as UTF-8.
fn decode_text(bytes: Vec<u8>, charset: Option<&str>) -> String {
    let table = match charset {
        Some("iso-8859-1" | "latin1") => |byte| char::from(byte),
        Some("windows-1252") => windows_1252,
        Some("iso-8859-15" | "latin9") => iso_8859_15,
        _ => return String::from_utf8_lossy(&bytes).into_owned(),
    };
    bytes.into_iter().map(table).collect()
}

fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9f => HIGH[usize::from(byte - 0x80)],
        byte => char::from(byte),
    }
}

fn iso_8859_15(byte: u8) -> char {
    match byte {
        0xa4 => '€',
        0xa6 => 'Š',
        0xa8 => 'š',
        0xb4 => 'Ž',
        0xb8 => 'ž',
        0xbc => 'Œ',
        0xbd => 'œ',
        0xbe => 'Ÿ',
        byte => char::from(byte),
    }
}

pub fn html_to_text(html: &str) -> String {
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

/// One message found by `search`.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub thread: String,
    pub subject: String,
    pub sender: String,
    /// Local date, from a `received` column holding Unix seconds.
    pub date: String,
    /// The Message-ID header, or empty.
    pub internet_id: String,
    /// Unix seconds, for ordering results from several accounts.
    pub received: f64,
    /// The provider's own web address for the message, or empty.
    pub link: String,
}

/// The newest messages containing every word, ignoring case and accents.
pub fn search(db: &Database, account: &str, words: &str, limit: usize) -> Result<Vec<Hit>> {
    search_table(db, "gmail_message", "''", account, words, limit)
}

/// `search` over either mail table. The names are constants, never user input.
pub(crate) fn search_table(
    db: &Database,
    table: &str,
    link: &str,
    account: &str,
    words: &str,
    limit: usize,
) -> Result<Vec<Hit>> {
    db.register_fold()?;
    let patterns: Vec<String> = matching::fold(words)
        .split_whitespace()
        .take(8)
        .map(str::to_owned)
        .collect();
    // Microsoft messages open by web link, so they need no thread.
    let thread = if table == "message" { "id" } else { "thread" };
    let mut sql = format!(
        "SELECT {thread}, subject, sender, date(received,'unixepoch','localtime'), \
         internet_id, received, {link} FROM {table} WHERE account=?1",
    );
    for index in 0..patterns.len() {
        sql.push_str(&format!(
            " AND instr(indexer_fold(lower(subject||' '||sender||' '||recipient||' '||cc||' '||body)), ?{})",
            index + 2
        ));
    }
    sql.push_str(&format!(" ORDER BY received DESC LIMIT {limit}"));
    let sql = std::ffi::CString::new(sql).map_err(|error| error.to_string())?;
    let query = db.prepare(&sql)?;
    query.bind(1, account)?;
    for (index, pattern) in patterns.iter().enumerate() {
        query.bind(index as i32 + 2, pattern)?;
    }
    let mut hits = Vec::new();
    while query.next()? {
        hits.push(Hit {
            thread: query.text(0),
            subject: query.text(1),
            sender: decode_header(&query.text(2)),
            date: query.text(3),
            internet_id: query.text(4),
            received: query.text(5).parse().unwrap_or_default(),
            link: query.text(6),
        });
    }
    Ok(hits)
}

pub fn count(db: &Database, account: &str) -> Result<u64> {
    let query = db.prepare(c"SELECT count(*) FROM gmail_message WHERE account=?1")?;
    query.bind(1, account)?;
    query.next()?;
    Ok(u64::try_from(query.integer(0)).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn search_needs_every_word_and_ignores_accents() {
        let (db, path) = test_database("search");
        let mut fake = Fake::listing(&["one", "two"]);
        fake.message("one", Ok(mail("Envío de factura")));
        fake.message("two", Ok(mail("Reunión")));
        sync_index(&fake, &db, "me", &|| false, &|_| {}).unwrap();
        let found = |words| search(&db, "me", words, 10).unwrap();
        assert_eq!(found("factura envio").len(), 1);
        assert_eq!(found("REUNION")[0].subject, "Reunión");
        assert!(found("factura reunion").is_empty());
        assert_eq!(found("").len(), 2);
        assert_eq!(count(&db, "me").unwrap(), 2);
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn western_charsets_are_decoded() {
        let text = decode_text(vec![0x80, 0xe9], Some("windows-1252"));
        assert_eq!(text, "€é");
        assert_eq!(decode_text(vec![0xa4], Some("iso-8859-15")), "€");
    }
}
