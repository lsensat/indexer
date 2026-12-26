use crate::{
    config,
    gmail_auth::{self, Account, Api, Result, decode_base64, required},
    http::escape,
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

pub fn sync(cancelled: impl Fn() -> bool, progress: impl Fn(usize)) -> Result<String> {
    progress(0);
    let account = Account::load()?;
    let access = account.access()?;
    let api = Api::new(&access)?;
    let db = database(true)?;
    let cursor = {
        let query = db.prepare(c"SELECT history FROM gmail_state WHERE account=?1")?;
        query.bind(1, &account.email)?;
        if query.next()? {
            Some(query.text(0))
        } else {
            None
        }
    };
    let (ids, explicitly_deleted, checkpoint, all) = match cursor {
        Some(cursor) => match changes(&api, &cursor, &cancelled)? {
            Some((ids, deleted, checkpoint)) => {
                (ids.into_iter().collect(), deleted, checkpoint, false)
            }
            None => full_list(&api, &cancelled)?,
        },
        None => full_list(&api, &cancelled)?,
    };
    db.execute(c"BEGIN IMMEDIATE")?;
    let result = (|| {
        let delete = db.prepare(c"DELETE FROM gmail_message WHERE account=?1 AND id=?2")?;
        delete.bind(1, &account.email)?;
        let remove = |id: &str| {
            delete.bind(2, id)?;
            delete.run()
        };
        if all {
            let listed: HashSet<_> = ids.iter().collect();
            let existing = db.prepare(c"SELECT id FROM gmail_message WHERE account=?1")?;
            existing.bind(1, &account.email)?;
            let mut absent = Vec::new();
            while existing.next()? {
                let id = existing.text(0);
                if !listed.contains(&id) {
                    absent.push(id);
                }
            }
            drop(existing);
            for id in absent {
                remove(&id)?;
            }
        }
        for id in explicitly_deleted {
            remove(&id)?;
        }
        let write = db.prepare(
            c"INSERT OR REPLACE INTO gmail_message
            (account,id,thread,subject,sender,recipient,cc,received,attachments,body,internet_id)
            VALUES (?1,?2,?3,?4,?5,?6,?7,CAST(?8 AS REAL),?9,?10,?11)",
        )?;
        write.bind(1, &account.email)?;
        let existing = db.prepare(c"SELECT 1 FROM gmail_message WHERE account=?1 AND id=?2")?;
        existing.bind(1, &account.email)?;
        let mut processed = 0;
        for id in ids {
            ensure_active(&cancelled)?;
            if all {
                existing.bind(2, &id)?;
                let already_indexed = existing.next()?;
                existing.reset()?;
                if already_indexed {
                    continue;
                }
            }
            let message = api.get(&format!(
                "/messages/{}?format=full&fields=id,threadId,labelIds,internalDate,payload,snippet",
                escape(&id)
            ));
            let message = match message {
                Ok(message) => message,
                Err(error) if error.0 == 404 => {
                    remove(&id)?;
                    continue;
                }
                Err(error) => return Err(error.to_string()),
            };
            if message["labelIds"].as_array().is_some_and(|labels| {
                labels
                    .iter()
                    .any(|label| matches!(label.as_str(), Some("SPAM" | "TRASH")))
            }) {
                remove(&id)?;
                continue;
            }
            let payload = &message["payload"];
            let (body, has_attachment) = body_text(&api, &id, payload)?;
            let date = local_date(required(&message, "internalDate")?)?.to_string();
            let subject = decode_header(header(payload, "Subject"));
            let from = header(payload, "From");
            let to = header(payload, "To");
            let cc = header(payload, "Cc");
            for (position, value) in [
                id.as_str(),
                required(&message, "threadId")?,
                &subject,
                from,
                to,
                cc,
                &date,
            ]
            .into_iter()
            .enumerate()
            {
                write.bind(position as i32 + 2, value)?;
            }
            write.bind_boolean(9, Some(has_attachment))?;
            write.bind(10, &body)?;
            write.bind(11, header(payload, "Message-ID"))?;
            write.run()?;
            processed += 1;
            if processed % 40 == 0 {
                db.execute(c"COMMIT; BEGIN IMMEDIATE")?;
                progress(processed);
            }
        }
        let save =
            db.prepare(c"INSERT OR REPLACE INTO gmail_state (account,history) VALUES (?1,?2)")?;
        save.bind(1, &account.email)?;
        save.bind(2, &checkpoint)?;
        save.run()?;
        ensure_active(&cancelled)?;
        crate::storage_info::record_sync(&db)
    })();
    if let Err(error) = result {
        let _ = db.execute(c"ROLLBACK");
        return Err(error);
    }
    db.execute(c"COMMIT")?;
    Ok(format!(
        "{} · {} Gmail messages indexed",
        account.email,
        count(&db, &account.email)?
    ))
}

type SyncChanges = (HashSet<String>, HashSet<String>, String);

fn full_list(
    api: &Api<'_>,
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
    api: &Api<'_>,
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

fn body_text(api: &Api<'_>, id: &str, payload: &Value) -> Result<(String, bool)> {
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
            data = api
                .get(&format!(
                    "/messages/{}/attachments/{}",
                    escape(id),
                    escape(attachment)
                ))
                .map_err(|e| e.to_string())?;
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
        if let Some(tag) = rest
            .strip_prefix('<')
            .and_then(|value| value.split_once('>'))
        {
            let name = tag
                .0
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
            rest = tag.1;
            continue;
        }
        if skip.is_none()
            && let Some(after) = rest.strip_prefix('&')
        {
            if let Some(end) = after
                .get(..after.len().min(16))
                .and_then(|prefix| prefix.find(';'))
            {
                let entity = &after[..end];
                let letter = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    name if name.starts_with("#x") => u32::from_str_radix(&name[2..], 16)
                        .ok()
                        .and_then(char::from_u32),
                    name if name.starts_with('#') => {
                        name[1..].parse().ok().and_then(char::from_u32)
                    }
                    _ => None,
                };
                if let Some(letter) = letter {
                    output.push(letter);
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        let character = rest.chars().next().unwrap();
        if skip.is_none() {
            output.push(character);
        }
        rest = &rest[character.len_utf8()..];
    }
    output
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
}
