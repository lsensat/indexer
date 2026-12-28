use crate::{config, credentials, mail_filter, sqlite::Database, storage_info};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

#[path = "messaging_api.rs"]
mod api;

use indexer_core::chat::{
    self, Account, Kind, Registration, SCHEMA, now, valid_link, valid_slack_client_id,
};

pub type Result<T> = std::result::Result<T, String>;
const SYNC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
const LIMIT: usize = 100;
const SLACK_REGISTRATION_FILE: &str = "slack-messages-client-id.txt";
static INDEX_ACCESS: [RwLock<()>; 2] = [RwLock::new(()), RwLock::new(())];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Slack,
    Teams,
}

impl Source {
    pub const ALL: [Self; 2] = [Self::Slack, Self::Teams];

    pub fn label(self) -> &'static str {
        match self {
            Self::Slack => "Slack",
            Self::Teams => "Teams",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Slack => "slack-messages",
            Self::Teams => "teams-messages",
        }
    }

    fn credential_file(self) -> String {
        format!("{}-account", self.key())
    }

    pub fn connected(self) -> bool {
        config::data_directory().is_ok_and(|dir| {
            dir.join(format!("{}.bin", self.credential_file()))
                .is_file()
        })
    }

    pub fn connect_title(self) -> &'static str {
        match self {
            Self::Slack => "Connect Slack",
            Self::Teams => "Connect Teams",
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Self::Slack => Kind::Slack,
            Self::Teams => Kind::Teams,
        }
    }

    pub fn registration(self) -> Option<Registration> {
        match self {
            Self::Slack => slack_registration(),
            Self::Teams => teams_registration(),
        }
    }

    pub fn registration_required(self) -> &'static str {
        self.kind().registration_required()
    }

    pub fn ready_to_connect(self) -> bool {
        self.registration().is_some()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub slack: bool,
    pub teams: bool,
}

impl Preferences {
    pub fn enabled(self, source: Source) -> bool {
        match source {
            Source::Slack => self.slack,
            Source::Teams => self.teams,
        }
    }
}

fn slack_registration() -> Option<Registration> {
    let client = option_env!("INDEXER_SLACK_CLIENT_ID")
        .map(str::to_owned)
        .or_else(|| std::env::var("INDEXER_SLACK_CLIENT_ID").ok())
        .or_else(|| load(Source::Slack).ok().map(|account| account.client))
        .or_else(|| {
            let dir = config::data_directory().ok()?;
            fs::read_to_string(dir.join(SLACK_REGISTRATION_FILE)).ok()
        })?;
    Registration::slack(&client)
}

pub fn teams_registration() -> Option<Registration> {
    if let Some(client) = option_env!("INDEXER_TEAMS_CLIENT_ID") {
        return Registration::teams(client, option_env!("INDEXER_TEAMS_TENANT_ID"));
    }
    if let Ok(client) = std::env::var("INDEXER_TEAMS_CLIENT_ID") {
        let tenant = std::env::var("INDEXER_TEAMS_TENANT_ID").ok();
        return Registration::teams(&client, tenant.as_deref());
    }
    if let Ok(account) = load(Source::Teams) {
        return Registration::teams(&account.client, account.tenant.as_deref());
    }
    Registration::teams(&crate::microsoft_mail::client_id(), None)
}

fn load(source: Source) -> Result<Account> {
    credentials::load_account(&source.credential_file())
}

fn save(account: &Account, source: Source) -> Result<()> {
    credentials::save_account(&source.credential_file(), account)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub source: Source,
    pub text: String,
    pub sender: String,
    pub location: String,
    pub sent: u64,
    pub link: String,
}

impl Message {
    pub fn url(&self) -> Option<&str> {
        valid_link(self.source.kind(), &self.link).then_some(&self.link)
    }
}

fn index(source: Source, write: bool) -> Result<Option<Database>> {
    let dir = config::data_directory()?;
    let path = dir.join(crate::storage_info::IndexSource::from_messaging(source).filename());
    if !write && !path.is_file() {
        return Ok(None);
    }
    if write {
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let db = if write {
        let db = Database::connect(&path, true)?;
        db.execute(SCHEMA)?;
        chat::initialize(&db)?;
        db
    } else {
        let db = Database::connect(&path, false)?;
        db.register_fold()?;
        db
    };
    Ok(Some(db))
}

fn remove_file(path: std::path::PathBuf) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Could not clear local messaging data. {error}")),
    }
}

fn purge(source: Source) -> Result<()> {
    let _guard = INDEX_ACCESS[source as usize].write().unwrap();
    let dir = config::data_directory()?;
    for name in crate::storage_info::IndexSource::from_messaging(source).database_files() {
        remove_file(dir.join(name))?;
    }
    Ok(())
}

fn sync(
    source: Source,
    cancelled: &impl Fn() -> bool,
    running: &impl Fn(String, bool),
) -> Result<String> {
    let mut account = load(source)?;
    let db = index(source, true)?.ok_or("Could not open the local message index.")?;
    let report_at = std::cell::Cell::new(std::time::Instant::now());
    let progress = |checked| {
        if report_at.get().elapsed() >= Duration::from_millis(450) {
            running(format!("{checked} messages checked"), true);
            report_at.set(std::time::Instant::now());
        }
    };
    let sync = chat::Sync::begin(&db, now(), &progress)?;
    let restricted = api::scan(source.kind(), &mut account, cancelled, &sync)?;
    if cancelled() {
        return Err("Indexing stopped.".into());
    }
    let total = sync.finish(restricted == 0)?;
    if restricted == 0 {
        db.transaction(|| storage_info::record_sync(&db))?;
    }
    let suffix = if restricted == 0 {
        String::new()
    } else {
        format!(" · {restricted} conversations unavailable")
    };
    Ok(format!("{} · {total} indexed{suffix}", account.label))
}

#[derive(Default)]
pub struct Matches {
    pub messages: Vec<Message>,
    pub capped: bool,
    pub unavailable: Vec<Source>,
}

fn read_messages(
    db: &Database,
    source: Source,
    terms: &[mail_filter::SearchTerm],
    cancelled: &(impl Fn() -> bool + Sync),
) -> Result<Matches> {
    let sql = if db.prepare(c"SELECT folded FROM message LIMIT 0").is_ok() {
        c"SELECT text,sender,location,sent,link FROM message WHERE instr(folded,?1)>0 ORDER BY sent DESC"
    } else {
        // An existing index can be searched before its first background migration finishes.
        c"SELECT text,sender,location,sent,link FROM message
            WHERE instr(indexer_fold(lower(text || char(10) || sender || char(10) || location)),?1)>0 ORDER BY sent DESC"
    };
    let check_terms = terms.len() > 1 || terms.iter().any(|term| term.quoted);
    db.with_cancellation(cancelled, || {
        let row = db.prepare(sql)?;
        row.bind(1, mail_filter::metadata_fragment(terms))?;
        let mut matches = Matches::default();
        while !cancelled() && row.next()? {
            let text = row.text(0);
            let sender = row.text(1);
            let location = row.text(2);
            if check_terms
                && !mail_filter::matches_across_fields(terms, &[&text, &sender, &location])
            {
                continue;
            }
            if matches.messages.len() == LIMIT {
                matches.capped = true;
                break;
            }
            let snippet = text
                .split_whitespace()
                .flat_map(|word| word.chars().chain(std::iter::once(' ')))
                .take(500)
                .collect::<String>()
                .trim_end()
                .to_owned();
            matches.messages.push(Message {
                source,
                text: snippet,
                sender,
                location,
                sent: row.text(3).parse().unwrap_or(0),
                link: row.text(4),
            });
        }
        Ok(matches)
    })
}

fn search_sources(
    sources: &[Source],
    search: impl Fn(Source) -> Result<Matches> + Sync,
) -> Result<Matches> {
    let mut matches = Matches::default();
    let mut first_error = None;
    let mut successes = 0;
    let mut merge = |source, result: Result<Matches>| match result {
        Ok(mut found) => {
            successes += 1;
            matches.capped |= found.capped;
            matches.messages.append(&mut found.messages);
        }
        Err(error) => {
            matches.unavailable.push(source);
            first_error
                .get_or_insert_with(|| format!("{} search unavailable. {error}", source.label()));
        }
    };
    match sources {
        [first, second] => std::thread::scope(|scope| {
            let first_job = scope.spawn(|| search(*first));
            let second_result = search(*second);
            let first_result = first_job
                .join()
                .unwrap_or_else(|_| Err("Search worker stopped.".into()));
            merge(*first, first_result);
            merge(*second, second_result);
        }),
        [source] => merge(*source, search(*source)),
        [] => {}
        _ => unreachable!("only the configured messaging providers can be searched"),
    }
    if successes == 0
        && let Some(error) = first_error
    {
        return Err(error);
    }
    matches
        .messages
        .sort_by_key(|message| std::cmp::Reverse(message.sent));
    matches.capped |= matches.messages.len() > LIMIT;
    matches.messages.truncate(LIMIT);
    Ok(matches)
}

pub fn search(
    preferences: Preferences,
    source: Option<Source>,
    query: &str,
    cancelled: impl Fn() -> bool + Sync,
) -> Result<Matches> {
    let terms = mail_filter::search_terms(query, true);
    if terms.is_empty() || cancelled() {
        return Ok(Matches::default());
    }
    let sources: Vec<_> = Source::ALL
        .into_iter()
        .filter(|&provider| {
            source.is_none_or(|source| source == provider)
                && preferences.enabled(provider)
                && provider.connected()
        })
        .collect();
    search_sources(&sources, |provider| {
        if cancelled() {
            return Ok(Matches::default());
        }
        let _guard = INDEX_ACCESS[provider as usize]
            .read()
            .map_err(|error| error.to_string())?;
        let Some(db) = index(provider, false)? else {
            return Ok(Matches::default());
        };
        read_messages(&db, provider, &terms, &cancelled)
    })
}

enum Action {
    Enabled(u64, bool),
    Connect(u64, Registration),
    Disconnect(u64),
    Refresh,
}

pub struct Worker {
    commands: mpsc::Sender<Action>,
    epoch: Arc<AtomicU64>,
}

impl Worker {
    pub fn start(
        source: Source,
        owner: isize,
        // `None` while the settings are unreadable: neither sync nor delete anything.
        mut enabled: Option<bool>,
        report: impl Fn(String, bool) + Send + 'static,
    ) -> Self {
        let (commands, requests) = mpsc::channel();
        let epoch = Arc::new(AtomicU64::new(0));
        let current = Arc::clone(&epoch);
        std::thread::spawn(move || {
            let mut active = 0;
            let mut sync_now = enabled == Some(true) && source.connected();
            let mut wait = SYNC_INTERVAL;
            if enabled == Some(false)
                && let Err(error) = purge(source)
            {
                report(error, false);
            }
            loop {
                let cancelled = || current.load(Ordering::Acquire) != active;
                if sync_now && enabled == Some(true) && source.connected() && !cancelled() {
                    report("Reading accessible conversations…".into(), true);
                    let result = sync(source, &cancelled, &report);
                    wait = if result.is_ok() {
                        SYNC_INTERVAL
                    } else {
                        RETRY_INTERVAL
                    };
                    if !cancelled() {
                        report(result.unwrap_or_else(|error| error), false);
                    }
                }
                sync_now = false;
                match requests.recv_timeout(wait) {
                    Ok(Action::Enabled(next, value)) => {
                        active = next;
                        enabled = Some(value);
                        if value {
                            sync_now = source.connected();
                            if !sync_now {
                                report("Connect an account to start indexing.".into(), false);
                            }
                        } else {
                            report(
                                purge(source).map_or_else(
                                    |error| error,
                                    |_| "Indexing off · Local messages cleared".into(),
                                ),
                                false,
                            );
                        }
                    }
                    Ok(Action::Connect(next, registration)) => {
                        active = next;
                        report("Waiting for authorization in your browser…".into(), true);
                        let result = api::authorize(source.kind(), owner, registration).and_then(
                            |account| {
                                if !load(source)
                                    .is_ok_and(|prior| prior.identity == account.identity)
                                {
                                    purge(source)?;
                                }
                                save(&account, source)
                            },
                        );
                        match result {
                            Ok(()) => {
                                sync_now = enabled == Some(true);
                                if !sync_now {
                                    report(
                                        "Connected · Enable indexing and save to start.".into(),
                                        false,
                                    );
                                }
                            }
                            Err(error) => report(error, false),
                        }
                    }
                    Ok(Action::Disconnect(next)) => {
                        active = next;
                        // Preserve the public app identifier when removing the account credentials.
                        if source == Source::Slack
                            && let Ok(account) = load(source)
                            && valid_slack_client_id(&account.client)
                            && let Ok(dir) = config::data_directory()
                        {
                            let _ = config::write_atomic(
                                &dir.join(SLACK_REGISTRATION_FILE),
                                account.client.as_bytes(),
                            );
                        }
                        let result = purge(source).and_then(|_| {
                            remove_file(
                                config::data_directory()?
                                    .join(format!("{}.bin", source.credential_file())),
                            )
                        });
                        report(
                            result.map_or_else(
                                |error| error,
                                |_| "Disconnected · Local messages cleared".into(),
                            ),
                            false,
                        );
                    }
                    Ok(Action::Refresh) => sync_now = true,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if enabled == Some(true) && source.connected() {
                            sync_now = true;
                        } else if enabled == Some(false)
                            && let Err(error) = purge(source)
                        {
                            report(error, false);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self { commands, epoch }
    }

    pub fn enable(&self, enabled: bool) {
        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.commands.send(Action::Enabled(epoch, enabled));
    }

    pub fn connect(&self, registration: Registration) {
        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.commands.send(Action::Connect(epoch, registration));
    }

    pub fn disconnect(&self) {
        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.commands.send(Action::Disconnect(epoch));
    }

    pub fn refresh(&self) {
        let _ = self.commands.send(Action::Refresh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, path::Path, sync::Mutex};

    #[test]
    fn combined_search_runs_both_sources_and_keeps_healthy_results() {
        let (started, waiting) = mpsc::channel();
        let waiting = Mutex::new(waiting);
        let matches = search_sources(&Source::ALL, |source| {
            if source == Source::Teams {
                started.send(()).unwrap();
                return Err("Could not read the Teams index.".into());
            }
            waiting
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(2))
                .unwrap();

            let db = Database::connect(Path::new(":memory:"), true)?;
            db.execute(SCHEMA)?;
            db.execute(
                c"INSERT INTO message VALUES
                ('general','1','Réunion publique','Laura','General',50,'1'),
                ('general','2','Réunion publique','Laura','General',75,'2'),
                ('general','3','Réunion privée','Laura','General',80,'3')",
            )?;
            chat::initialize(&db)?;
            let terms = mail_filter::search_terms("laura \"reunion publique\"", true);
            read_messages(&db, source, &terms, &|| false)
        })
        .unwrap();
        assert_eq!(matches.unavailable, [Source::Teams]);
        assert_eq!(
            matches
                .messages
                .iter()
                .map(|message| message.sent)
                .collect::<Vec<_>>(),
            [75, 50]
        );
        assert!(!matches.capped);
    }

    #[test]
    fn sqlite_can_cancel_a_long_scan_without_affecting_the_next_query() {
        let db = Database::connect(Path::new(":memory:"), true).unwrap();
        let hits = Cell::new(0);
        let should_cancel = || {
            hits.set(hits.get() + 1);
            hits.get() >= 2
        };
        let interrupted = db.with_cancellation(&should_cancel, || {
            db.prepare(
                c"WITH RECURSIVE seq(i) AS (VALUES(0) UNION ALL
                SELECT i+1 FROM seq WHERE i<1000000) SELECT sum(i) FROM seq",
            )?
            .next()
        });
        assert!(interrupted.is_err());
        assert_eq!(hits.get(), 2);
        assert!(db.prepare(c"SELECT 1").unwrap().next().unwrap());
    }
}
