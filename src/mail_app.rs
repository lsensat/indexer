use crate::{
    apps,
    config::{self, InstalledApp},
    gmail, microsoft_mail,
    outlook::{self, Message},
    spark_mail,
    sqlite::Database,
};
use std::ffi::c_void;
use windows::Win32::{
    Foundation::{HGLOBAL, HWND},
    System::{
        DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard},
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

type Result<T> = std::result::Result<T, String>;

fn database(write: bool) -> Result<Database> {
    let dir = config::data_directory()?;
    if write {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let db = Database::connect(&dir.join("mail-app-links.sqlite"), write)?;
    if write {
        db.execute(c"PRAGMA secure_delete=ON; CREATE TABLE IF NOT EXISTS spark_link (
            store TEXT NOT NULL, message TEXT NOT NULL, url TEXT NOT NULL, PRIMARY KEY (store,message))")?;
    }
    Ok(db)
}

pub fn wants_spark(preferred: Option<&InstalledApp>) -> bool {
    preferred.is_some_and(apps::spark_mail_app)
}

fn spark_link(url: &str) -> bool {
    // Use only Spark's private native protocol, with the payload copied by the user.
    ["readdle-spark://bl=", "readdlespark://bl="]
        .iter()
        .any(|prefix| {
            url.strip_prefix(prefix).is_some_and(|body| {
                !body.is_empty()
                    && body.len() < 8192
                    && body
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic() && byte != b'\\')
            })
        })
}

pub unsafe fn remember_spark_link(window: HWND, message: &Message) -> Result<()> {
    let url = clipboard_text(window).ok_or("Copy the email’s private deep link in Spark first.")?;
    let url = url.trim();
    if !spark_link(url) {
        return Err("In Spark, use Copy Deep Link for this email, then press Ctrl+L here.".into());
    }
    let db = database(true)?;
    let write = db.prepare(c"INSERT OR REPLACE INTO spark_link VALUES (?1,?2,?3)")?;
    write.bind(1, &message.store_id)?;
    write.bind(2, &message.entry_id)?;
    write.bind(3, url)?;
    write.run()
}

fn saved_spark_link(message: &Message) -> Result<Option<String>> {
    let db = database(false)?;
    let row = db.prepare(c"SELECT url FROM spark_link WHERE store=?1 AND message=?2")?;
    row.bind(1, &message.store_id)?;
    row.bind(2, &message.entry_id)?;
    Ok(row
        .next()?
        .then(|| row.text(0))
        .filter(|url| spark_link(url)))
}

unsafe fn clipboard_text(window: HWND) -> Option<String> {
    OpenClipboard(Some(window)).ok()?;
    let value = (|| {
        let data = GetClipboardData(u32::from(CF_UNICODETEXT.0)).ok()?;
        let memory = HGLOBAL(data.0);
        let size = (GlobalSize(memory) / std::mem::size_of::<u16>()).min(16_384);
        if size == 0 {
            return None;
        }
        let address: *mut c_void = GlobalLock(memory);
        if address.is_null() {
            return None;
        }
        let text = std::slice::from_raw_parts(address.cast::<u16>(), size);
        let value = text
            .iter()
            .position(|&unit| unit == 0)
            .and_then(|end| String::from_utf16(&text[..end]).ok());
        let _ = GlobalUnlock(memory);
        value
    })();
    let _ = CloseClipboard();
    value
}

pub unsafe fn open(owner: HWND, message: &Message, preferred: Option<&InstalledApp>) -> bool {
    let use_spark = wants_spark(preferred);
    let is_gmail = gmail::is_gmail(message);
    let info = if is_gmail {
        gmail::open_info(message).map(|(url, internet_id)| (Some(url), internet_id))
    } else if microsoft_mail::is_microsoft(message) {
        microsoft_mail::open_info(message)
    } else {
        if use_spark && let Some((account, internet_id)) = outlook::message_identity(message) {
            if open_in_spark(owner, message, &account, &internet_id, None) {
                return true;
            }
            let url = microsoft_mail::web_link_for(&account, &internet_id)
                .or_else(|| gmail_search_url(&account, &internet_id));
            if let Some(url) = url
                && apps::shell_open(owner, &url)
            {
                return true;
            }
        }
        if use_spark && let Ok(preview) = outlook::preview(message) {
            return crate::mail_browser::show(owner, &preview);
        }
        return outlook::open(message).is_ok();
    };
    let Ok((url, internet_id)) = info else {
        return false;
    };
    if use_spark
        && open_in_spark(
            owner,
            message,
            &message.inbox,
            &internet_id,
            is_gmail.then_some(&message.entry_id),
        )
    {
        return true;
    }
    if preferred.is_none_or(apps::classic_outlook_mail_app)
        && !internet_id.is_empty()
        && let Ok(candidates) = mail_index_path_messages(message)
        && outlook::open_cloud_match(&candidates, &internet_id)
    {
        return true;
    }
    if let Some(url) = url
        && apps::shell_open(owner, &url)
    {
        return true;
    }
    use_spark
        && microsoft_mail::is_microsoft(message)
        && microsoft_mail::preview(message)
            .is_ok_and(|preview| crate::mail_browser::show(owner, &preview))
}

unsafe fn open_in_spark(
    owner: HWND,
    message: &Message,
    account: &str,
    internet_id: &str,
    gmail_id: Option<&str>,
) -> bool {
    let saved = saved_spark_link(message).ok().flatten();
    spark_mail::find(message, account, internet_id, gmail_id, saved.as_deref())
        .is_some_and(|url| apps::shell_open(owner, &url))
}

fn gmail_search_url(account: &str, internet_id: &str) -> Option<String> {
    let (_, domain) = account.split_once('@')?;
    let domain = domain.to_ascii_lowercase();
    let id = spark_mail::trimmed_message_id(internet_id);
    if !matches!(domain.as_str(), "gmail.com" | "googlemail.com")
        || id.is_empty()
        || id.contains(char::is_whitespace)
    {
        return None;
    }
    Some(format!(
        "https://mail.google.com/mail/?authuser={}#search/{}",
        crate::http::escape(account),
        crate::http::escape(&format!("rfc822msgid:{id}"))
    ))
}

fn mail_index_path_messages(message: &Message) -> Result<Vec<Message>> {
    let path = crate::mail_index::database_path()?;
    crate::mail_index::OutlookIndex::open(&path, false)?.matching_outlook_messages(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_accepts_spark_private_message_protocol() {
        assert!(spark_link("readdle-spark://bl=abc123%3D"));
        assert!(!spark_link("https://sparkmailapp.com/e/shared"));
        assert!(!spark_link("readdle-spark://bl=abc\n"));
    }
}
