//! The Microsoft mail index: folder by folder delta sync from Microsoft Graph.

use crate::{
    gmail::{self, Hit, Result, Service, html_to_text},
    net::escape,
    sqlite::Database,
};
use serde_json::Value;
use std::collections::HashSet;

pub const SCOPES: &str =
    "https://graph.microsoft.com/Mail.Read https://graph.microsoft.com/User.Read offline_access";
pub const GRAPH: &str = "https://graph.microsoft.com";
/// Ask for stable ids and plain text, in pages that fit in memory.
pub const PREFER: &str =
    "IdType=\"ImmutableId\", outlook.body-content-type=\"text\", odata.maxpagesize=25";

pub const SCHEMA: &std::ffi::CStr = c"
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

pub fn graph_path(link: &str) -> Result<&str> {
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

/// Brings the index of one account up to date. Each page is saved with its
/// checkpoint, so an interrupted sync resumes where it stopped.
pub fn sync_index(
    graph: &dyn Service,
    db: &Database,
    account: &str,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(usize),
) -> Result<()> {
    let folders = list_folders(graph, &cancelled)?;
    let known = {
        let state = db.prepare(c"SELECT folder FROM folder_state WHERE account=?1")?;
        state.bind(1, account)?;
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
            clear_folder(db, account, &folder)?;
            let remove = db.prepare(c"DELETE FROM folder_state WHERE account=?1 AND folder=?2")?;
            remove.bind(1, account)?;
            remove.bind(2, &folder)?;
            remove.run()
        })?;
    }
    let mut processed = 0;
    for folder in folders {
        sync_folder(db, graph, account, &folder, cancelled, |count| {
            processed += count;
            progress(processed);
        })?;
    }
    Ok(())
}

fn list_folders(graph: &dyn Service, cancelled: &dyn Fn() -> bool) -> Result<HashSet<String>> {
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
    graph: &dyn Service,
    account: &str,
    folder: &str,
    cancelled: &dyn Fn() -> bool,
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
            apply_page(graph, db, account, folder, messages)?;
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

pub fn apply_page(
    service: &dyn Service,
    db: &Database,
    account: &str,
    folder: &str,
    messages: &[Value],
) -> Result<()> {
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
            .find_map(|field| {
                let millis = utc_millis(message[field].as_str()?)?;
                service.date(&millis.to_string()).ok()
            })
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
            text = html_to_text(body);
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

/// Milliseconds since 1970 for a UTC time such as `2025-01-04T12:15:00Z`.
pub fn utc_millis(value: &str) -> Option<u64> {
    if !value.ends_with('Z') && !value.ends_with("+00:00") {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| value.get(range)?.parse::<u32>().ok();
    let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (hour, minute, second) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let lengths = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let length = *lengths.get(month.checked_sub(1)? as usize)?;
    if day == 0 || day > length || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days from the civil date, counting years from March so leap days come last.
    let shifted = i64::from(year) - i64::from(month <= 2);
    let era = shifted.div_euclid(400);
    let of_era = shifted - era * 400;
    let of_year = i64::from((153 * ((month + 9) % 12) + 2) / 5 + day - 1);
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    let seconds = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
    u64::try_from(seconds).ok().map(|seconds| seconds * 1000)
}

pub fn count(db: &Database, account: &str) -> Result<u64> {
    let row = db.prepare(c"SELECT count(*) FROM message WHERE account=?1")?;
    row.bind(1, account)?;
    row.next()?;
    row.text(0)
        .parse()
        .map_err(|_| "Could not count Microsoft messages.".into())
}

pub fn outlook_url(url: &str) -> bool {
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

/// The newest messages containing every word, ignoring case and accents.
pub fn search(db: &Database, account: &str, words: &str, limit: usize) -> Result<Vec<Hit>> {
    gmail::search_table(db, "message", "web_link", account, words, limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::HttpError;
    use std::cell::RefCell;

    struct Fake(RefCell<Vec<String>>);

    impl Service for Fake {
        fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
            self.0.borrow_mut().push(path.to_owned());
            Ok(if path.starts_with("/v1.0/me/mailFolders?") {
                serde_json::json!({"value": [{"id": "inbox"}]})
            } else {
                serde_json::json!({
                    "value": [{"id": "one", "subject": "Presupuesto añual",
                        "receivedDateTime": "2025-01-04T12:15:00Z",
                        "webLink": "https://outlook.office.com/owa/?ItemID=1",
                        "from": {"emailAddress": {"name": "Jane", "address": "j@example.com"}}}],
                    "@odata.deltaLink": "https://graph.microsoft.com/v1.0/next"
                })
            })
        }

        fn date(&self, millis: &str) -> Result<f64> {
            millis
                .parse::<f64>()
                .map(|millis| millis / 1000.0)
                .map_err(|e| e.to_string())
        }
    }

    #[test]
    fn a_sync_saves_messages_and_continues_from_its_checkpoint() {
        let db = Database::connect(std::path::Path::new(":memory:"), true).unwrap();
        db.execute(SCHEMA).unwrap();
        let fake = Fake(RefCell::default());
        sync_index(&fake, &db, "me", &|| false, &|_| {}).unwrap();
        sync_index(&fake, &db, "me", &|| false, &|_| {}).unwrap();
        assert_eq!(
            fake.0.borrow().last().map(String::as_str),
            Some("/v1.0/next")
        );
        assert_eq!(count(&db, "me").unwrap(), 1);
        let hits = search(&db, "me", "anual jane", 5).unwrap();
        assert_eq!(hits[0].received, 1_735_992_900.0);
        assert_eq!(hits[0].link, "https://outlook.office.com/owa/?ItemID=1");
    }

    #[test]
    fn utc_times_and_links_are_checked() {
        assert_eq!(utc_millis("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            utc_millis("2024-02-29T23:59:59+00:00"),
            Some(1_709_251_199_000)
        );
        assert_eq!(utc_millis("2025-02-29T00:00:00Z"), None);
        assert_eq!(utc_millis("2025-01-01T00:00:00+01:00"), None);
        assert!(!outlook_url("https://outlook.office.com.evil.example/owa/"));
        assert!(graph_path("https://graph.microsoft.com.evil.example/v1.0/me").is_err());
    }
}
