use crate::{config, files, messaging, sqlite::Database};
use std::{
    ffi::{CStr, OsStr},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const INDEX_SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

const MAIL_SYNC: &CStr = c"SELECT completed FROM index_sync WHERE id=1";
const FOLDER_SYNC: &CStr = c"SELECT max(updated) FROM root WHERE updated>0";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum IndexSource {
    CloudFolders,
    Outlook,
    Gmail,
    MicrosoftMail,
    Slack,
    Teams,
}

impl IndexSource {
    pub const ALL: [Self; 6] = [
        Self::CloudFolders,
        Self::Outlook,
        Self::Gmail,
        Self::MicrosoftMail,
        Self::Slack,
        Self::Teams,
    ];

    pub fn from_messaging(source: messaging::Source) -> Self {
        match source {
            messaging::Source::Slack => Self::Slack,
            messaging::Source::Teams => Self::Teams,
        }
    }

    pub fn messaging(self) -> Option<messaging::Source> {
        match self {
            Self::Slack => Some(messaging::Source::Slack),
            Self::Teams => Some(messaging::Source::Teams),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CloudFolders => "Cloud folders",
            Self::Outlook => "Classic Outlook",
            Self::Gmail => "Gmail",
            Self::MicrosoftMail => "Microsoft mail",
            Self::Slack => "Slack",
            Self::Teams => "Teams",
        }
    }

    pub fn filename(self) -> &'static str {
        match self {
            Self::CloudFolders => "cloud-files.sqlite",
            Self::Outlook => "outlook-index.sqlite3",
            Self::Gmail => "gmail-index.sqlite",
            Self::MicrosoftMail => "microsoft-mail.sqlite",
            Self::Slack => "slack-messages.sqlite",
            Self::Teams => "teams-messages.sqlite",
        }
    }

    fn count_query(self) -> &'static CStr {
        match self {
            Self::CloudFolders => c"SELECT count(*) FROM file",
            Self::Outlook => c"SELECT count(*) FROM mail",
            Self::Gmail => c"SELECT count(*) FROM gmail_message",
            Self::MicrosoftMail | Self::Slack | Self::Teams => c"SELECT count(*) FROM message",
        }
    }

    fn last_sync(self, db: &Database) -> Option<u64> {
        let stamp = match self {
            Self::CloudFolders => scalar(
                db,
                c"SELECT completed FROM index_sync WHERE id=1 AND EXISTS (SELECT 1 FROM root)",
            )
            .or_else(|| scalar(db, FOLDER_SYNC)),
            Self::Outlook => scalar(
                db,
                c"SELECT completed FROM index_sync WHERE id=1 AND EXISTS (SELECT 1 FROM inbox)",
            ),
            _ => scalar(db, MAIL_SYNC),
        };
        stamp.filter(|&value| value > 0)
    }

    pub fn database_files(self) -> impl Iterator<Item = String> {
        INDEX_SUFFIXES
            .into_iter()
            .map(move |suffix| format!("{}{suffix}", self.filename()))
    }

    fn owns_file(self, name: &OsStr) -> bool {
        name.to_str()
            .and_then(|name| name.strip_prefix(self.filename()))
            .is_some_and(|suffix| INDEX_SUFFIXES.contains(&suffix))
    }
}

pub struct SyncStatus {
    pub available: bool,
    pub busy: bool,
}

impl SyncStatus {
    pub fn can_start(&self) -> bool {
        self.available && !self.busy
    }
}

#[derive(Clone, Copy, Default)]
pub struct SourceStorage {
    pub count: Option<u64>,
    pub bytes: u64,
    pub last_sync: Option<u64>,
}

#[derive(Default)]
pub struct StorageInfo {
    sources: [SourceStorage; IndexSource::ALL.len()],
    pub other: u64,
    pub total: u64,
}

impl StorageInfo {
    pub fn source(&self, source: IndexSource) -> SourceStorage {
        self.sources[source as usize]
    }

    pub fn last_sync(&self) -> Option<(&'static str, u64)> {
        IndexSource::ALL
            .into_iter()
            .rev()
            .filter_map(|source| {
                self.source(source)
                    .last_sync
                    .map(|stamp| (source.label(), stamp))
            })
            .max_by_key(|(_, stamp)| *stamp)
    }
}

pub fn collect() -> Result<StorageInfo, String> {
    collect_from(&config::data_directory()?)
}

fn collect_from(dir: &Path) -> Result<StorageInfo, String> {
    let mut info = StorageInfo::default();
    for source in IndexSource::ALL {
        let row = &mut info.sources[source as usize];
        let path = dir.join(source.filename());
        if !path.is_file() {
            row.count = Some(0);
        } else if let Ok(db) = Database::connect(&path, false) {
            row.count = scalar(&db, source.count_query());
            row.last_sync = source.last_sync(&db);
        }
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(info),
        Err(error) => return Err(format!("Could not read Indexer storage. {error}")),
    };
    for entry in entries.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let name = entry.file_name();
        let bytes = metadata.len();
        match IndexSource::ALL
            .into_iter()
            .find(|source| source.owns_file(&name))
        {
            Some(source) => info.sources[source as usize].bytes += bytes,
            None => info.other += bytes,
        }
        info.total += bytes;
    }
    Ok(info)
}

fn scalar(db: &Database, sql: &std::ffi::CStr) -> Option<u64> {
    let count = db.prepare(sql).ok()?;
    count
        .next()
        .ok()?
        .then(|| count.text(0).parse::<u64>().ok())
        .flatten()
}

pub fn record_sync(db: &Database) -> Result<(), String> {
    let completed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?;
    db.execute(
        c"CREATE TABLE IF NOT EXISTS index_sync (
        id INTEGER PRIMARY KEY CHECK(id=1), completed INTEGER NOT NULL
    )",
    )?;
    let save = db.prepare(c"INSERT OR REPLACE INTO index_sync VALUES (1, CAST(?1 AS INTEGER))")?;
    save.bind(1, &completed.as_secs().to_string())?;
    save.run()
}

pub fn sync_label(last_sync: Option<(&str, u64)>) -> String {
    let Some((source, seconds)) = last_sync else {
        return "Last successful sync: Not yet recorded".into();
    };
    match sync_date(seconds) {
        Some(date) => format!("Last successful sync: {date} · {source}"),
        None => "Last successful sync: Date unavailable".into(),
    }
}

pub fn sync_date(seconds: u64) -> Option<String> {
    let ticks = seconds
        .checked_add(11_644_473_600)?
        .checked_mul(10_000_000)?;
    let date = files::date_label(Some(ticks));
    (!date.is_empty()).then_some(date)
}

pub fn size_label(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kib = bytes as f64 / 1024.0;
    if kib < 1024.0 {
        return format!("{kib:.1} KiB");
    }
    let mib = kib / 1024.0;
    if mib < 1024.0 {
        return format!("{mib:.1} MiB");
    }
    format!("{:.1} GiB", mib / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            for source in [IndexSource::Slack, IndexSource::Teams] {
                let _ = fs::remove_file(self.0.join(source.filename()));
            }
            let _ = fs::remove_file(self.0.join("config.yml"));
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn messaging_indexes_have_independent_counts_timestamps_and_disk_usage() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let directory = Fixture(std::env::temp_dir().join(format!(
            "indexer-storage-{}-{}",
            std::process::id(),
            now.as_nanos()
        )));
        fs::create_dir(&directory.0).unwrap();
        for (source, stamp, count) in [
            (IndexSource::Slack, 1_800, 1),
            (IndexSource::Teams, 1_200, 2),
        ] {
            let path = directory.0.join(source.filename());
            let db = Database::connect(&path, true).unwrap();
            db.execute(c"CREATE TABLE message (id INTEGER)").unwrap();
            for _ in 0..count {
                db.execute(c"INSERT INTO message VALUES (1)").unwrap();
            }
            record_sync(&db).unwrap();
            let saved = source.last_sync(&db).unwrap();
            let end = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            assert!((now.as_secs()..=end).contains(&saved));
            let update = db.prepare(c"UPDATE index_sync SET completed=?1").unwrap();
            update.bind(1, &stamp.to_string()).unwrap();
            update.run().unwrap();
        }
        fs::write(directory.0.join("config.yml"), b"sample").unwrap();
        let info = collect_from(&directory.0).unwrap();
        let slack = info.source(IndexSource::Slack);
        let teams = info.source(IndexSource::Teams);
        assert_eq!((slack.count, slack.last_sync), (Some(1), Some(1_800)));
        assert_eq!((teams.count, teams.last_sync), (Some(2), Some(1_200)));
        assert!(slack.bytes > 0 && teams.bytes > 0);
        assert_eq!(info.other, 6);
        assert_eq!(info.total, slack.bytes + teams.bytes + info.other);
        assert_eq!(info.last_sync(), Some(("Slack", 1_800)));
        assert_eq!(info.source(IndexSource::Gmail).count, Some(0));
        assert!(IndexSource::Teams.owns_file(OsStr::new("teams-messages.sqlite-wal")));
        assert!(!IndexSource::Teams.owns_file(OsStr::new("teams-messages.sqlite.bak")));
    }
}
