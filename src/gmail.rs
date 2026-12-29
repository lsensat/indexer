use crate::{
    config,
    gmail_auth::{self, Account, Api, Result},
    http::{HttpError, escape},
    mail_filter::{self, Attachments, Field, Query},
    mail_index::Search,
    outlook::{self, Message, Preview, PreviewContact},
    sqlite::{Database, Statement},
};
use indexer_core::gmail::{SCHEMA, Service, count, decode_header, sync_index};
use serde_json::Value;
use std::{path::Path, sync::RwLock};

static ACCOUNT_FILES: RwLock<()> = RwLock::new(());
use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::{
        Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
        Variant::SystemTimeToVariantTime,
    },
};

pub use gmail_auth::connected;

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

pub fn connect(owner: isize, client: Option<&Path>) -> Result<String> {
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

impl Service for Api {
    fn get(&self, path: &str) -> std::result::Result<Value, HttpError> {
        Api::get(self, path)
    }

    fn date(&self, millis: &str) -> Result<f64> {
        local_date(millis)
    }
}

pub fn sync(cancelled: impl Fn() -> bool, progress: impl Fn(usize)) -> Result<String> {
    progress(0);
    let account = Account::load()?;
    let api = Api::new(account.access()?, || Account::load()?.access())?;
    let db = database(true)?;
    let unread = sync_index(&api, &db, &account.email, &cancelled, &progress)?;
    db.transaction(|| crate::storage_info::record_sync(&db))?;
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
    use indexer_core::gmail::html_to_text;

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
