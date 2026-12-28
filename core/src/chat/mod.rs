//! Slack and Teams messages: reading the providers, storing and searching them.

mod api;
mod sync;

pub use api::{
    Authorization, Client, Request, apply_tokens, authorization, check_token_response, code_fields,
    expired, identify, refresh_fields, scan, token_endpoint, valid_link,
};
pub use sync::{Sync, initialize};

use crate::{matching, microsoft::valid_client_id, sqlite::Database};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Result<T> = std::result::Result<T, String>;

pub const SCHEMA: &std::ffi::CStr = c"
PRAGMA journal_mode=WAL;
PRAGMA secure_delete=ON;
CREATE TABLE IF NOT EXISTS message (
    conversation TEXT NOT NULL, id TEXT NOT NULL, text TEXT NOT NULL,
    sender TEXT NOT NULL, location TEXT NOT NULL, sent INTEGER NOT NULL, link TEXT NOT NULL,
    PRIMARY KEY (conversation,id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS message_date ON message(sent DESC);";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Slack,
    Teams,
}

impl Kind {
    pub const ALL: [Self; 2] = [Self::Slack, Self::Teams];

    pub fn label(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::Teams => "Teams",
        }
    }

    pub fn registration_required(self) -> &'static str {
        match self {
            Self::Slack => "Slack sign-in needs an app approved for your workspace.",
            Self::Teams => {
                "Teams sign-in needs an approved app registration from your organization."
            }
        }
    }
}

/// The public identifiers of the app registration used to sign in.
pub struct Registration {
    pub client: String,
    pub tenant: Option<String>,
}

impl Registration {
    pub fn slack(client: &str) -> Option<Self> {
        let client = client.trim();
        valid_slack_client_id(client).then(|| Self {
            client: client.into(),
            tenant: None,
        })
    }

    pub fn teams(client: &str, tenant: Option<&str>) -> Option<Self> {
        let client = client.trim();
        let tenant = tenant.map(str::trim).filter(|tenant| !tenant.is_empty());
        if !valid_client_id(client) || tenant.is_some_and(|tenant| !valid_client_id(tenant)) {
            return None;
        }
        Some(Self {
            client: client.into(),
            tenant: tenant.map(str::to_owned),
        })
    }
}

pub fn valid_slack_client_id(client: &str) -> bool {
    client.len() <= 80
        && client.split_once('.').is_some_and(|(first, second)| {
            !first.is_empty()
                && !second.is_empty()
                && first
                    .bytes()
                    .chain(second.bytes())
                    .all(|byte| byte.is_ascii_digit())
        })
}

#[derive(Serialize, Deserialize)]
pub struct Account {
    pub identity: String,
    pub label: String,
    pub client: String,
    #[serde(default)]
    pub tenant: Option<String>,
    pub access: String,
    pub refresh: Option<String>,
    pub expires: u64,
    pub workspace_url: Option<String>,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub struct IndexedMessage<'a> {
    pub conversation: &'a str,
    pub id: &'a str,
    pub text: &'a str,
    pub sender: &'a str,
    pub location: &'a str,
    pub sent: u64,
    pub link: &'a str,
}

pub fn count(db: &Database) -> Result<u64> {
    let row = db.prepare(c"SELECT count(*) FROM message")?;
    if row.next()? {
        row.text(0)
            .parse()
            .map_err(|_| "Could not read the message count.".into())
    } else {
        Ok(0)
    }
}

/// One message found by `search`.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub text: String,
    pub sender: String,
    pub location: String,
    pub sent: u64,
    pub link: String,
}

/// The newest messages containing every word, ignoring case and accents.
pub fn search(db: &Database, words: &str, limit: usize) -> Result<Vec<Found>> {
    let patterns: Vec<String> = matching::fold(words)
        .split_whitespace()
        .take(8)
        .map(str::to_owned)
        .collect();
    let mut sql = String::from("SELECT text,sender,location,sent,link FROM message WHERE 1");
    for index in 1..=patterns.len() {
        sql.push_str(&format!(" AND instr(folded, ?{index})"));
    }
    sql.push_str(&format!(" ORDER BY sent DESC LIMIT {limit}"));
    let sql = std::ffi::CString::new(sql).map_err(|error| error.to_string())?;
    let row = db.prepare(&sql)?;
    for (index, pattern) in patterns.iter().enumerate() {
        row.bind(index as i32 + 1, pattern)?;
    }
    let mut found = Vec::new();
    while row.next()? {
        found.push(Found {
            text: row.text(0),
            sender: row.text(1),
            location: row.text(2),
            sent: row.text(3).parse().unwrap_or(0),
            link: row.text(4),
        });
    }
    Ok(found)
}
