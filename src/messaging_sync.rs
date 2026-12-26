use super::{IndexedMessage, Result, count};
use crate::{matching, sqlite::Database, storage_info};

const RECONCILE_AFTER: u64 = 7 * 24 * 60 * 60;
const OVERLAP: u64 = 120;

pub(super) fn initialize(db: &Database) -> Result<()> {
    db.register_fold()?;
    db.transaction(|| {
        let mut folded = false;
        let mut seen = false;
        let columns = db.prepare(c"PRAGMA table_info(message)")?;
        while columns.next()? {
            match columns.text(1).as_str() {
                "folded" => folded = true,
                "seen" => seen = true,
                _ => {}
            }
        }
        drop(columns);
        if !folded {
            db.execute(c"ALTER TABLE message ADD COLUMN folded TEXT;
                UPDATE message SET folded=indexer_fold(lower(text || char(10) || sender || char(10) || location))")?;
        }
        if !seen { db.execute(c"ALTER TABLE message ADD COLUMN seen INTEGER NOT NULL DEFAULT 0")?; }
        db.execute(c"
            CREATE TABLE IF NOT EXISTS message_sync (
                id INTEGER PRIMARY KEY CHECK(id=1), cycle INTEGER NOT NULL,
                started INTEGER NOT NULL, last_full INTEGER NOT NULL, full INTEGER NOT NULL
            );
            INSERT OR IGNORE INTO message_sync VALUES (1,0,0,0,0);
            CREATE TABLE IF NOT EXISTS message_feed (
                name TEXT PRIMARY KEY, cycle INTEGER NOT NULL, next TEXT NOT NULL,
                through INTEGER NOT NULL, incomplete INTEGER NOT NULL
            ) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS slack_thread (
                conversation TEXT NOT NULL, parent TEXT NOT NULL, seen INTEGER NOT NULL,
                PRIMARY KEY(conversation,parent)
            ) WITHOUT ROWID;")
    })
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    pub since: u64,
    pub until: u64,
}

pub(super) enum PageError {
    ExpiredCursor,
    Failed(String),
}

impl From<String> for PageError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<&str> for PageError {
    fn from(error: &str) -> Self {
        Self::Failed(error.into())
    }
}

impl From<PageError> for String {
    fn from(error: PageError) -> Self {
        match error {
            PageError::ExpiredCursor => {
                "The provider expired a message page. Try syncing again.".into()
            }
            PageError::Failed(error) => error,
        }
    }
}

#[derive(Default)]
pub(super) struct Batch {
    entries: Vec<Change>,
    pub threads: Vec<(String, String)>,
    pub next: Option<String>,
    pub incomplete: bool,
}

enum Change {
    Save {
        conversation: String,
        id: String,
        text: String,
        sender: String,
        location: String,
        sent: u64,
        link: String,
    },
    Remove {
        conversation: String,
        id: String,
    },
}

impl Batch {
    pub fn add(&mut self, message: IndexedMessage<'_>) {
        self.entries.push(Change::Save {
            conversation: message.conversation.into(),
            id: message.id.into(),
            text: message.text.into(),
            sender: message.sender.into(),
            location: message.location.into(),
            sent: message.sent,
            link: message.link.into(),
        });
    }

    pub fn remove(&mut self, conversation: &str, id: &str) {
        self.entries.push(Change::Remove {
            conversation: conversation.into(),
            id: id.into(),
        });
    }
}

#[derive(Default)]
struct Feed {
    cycle: u64,
    next: String,
    through: u64,
    incomplete: bool,
}

pub(super) struct Sync<'a> {
    db: &'a Database,
    cycle: u64,
    started: u64,
    full: bool,
    progress: &'a dyn Fn(u64),
    checked: std::cell::Cell<u64>,
}

impl<'a> Sync<'a> {
    pub fn begin(db: &'a Database, time: u64, progress: &'a dyn Fn(u64)) -> Result<Self> {
        db.transaction(|| {
            let row =
                db.prepare(c"SELECT cycle, started, last_full, full FROM message_sync WHERE id=1")?;
            if !row.next()? {
                return Err("Missing messaging sync state.".into());
            }
            let mut cycle: u64 = row
                .text(0)
                .parse()
                .map_err(|_| "Invalid messaging sync cycle.")?;
            let mut started: u64 = row
                .text(1)
                .parse()
                .map_err(|_| "Invalid messaging sync date.")?;
            let previous: u64 = row
                .text(2)
                .parse()
                .map_err(|_| "Invalid messaging reconciliation date.")?;
            let mut full = row.text(3) == "1";
            drop(row);
            if started == 0 {
                cycle = cycle
                    .checked_add(1)
                    .ok_or("Messaging sync cycle exhausted.")?;
                started = time.max(1);
                full = previous == 0 || time.saturating_sub(previous) >= RECONCILE_AFTER;
                let update =
                    db.prepare(c"UPDATE message_sync SET cycle=?1,started=?2,full=?3 WHERE id=1")?;
                update.bind(1, &cycle.to_string())?;
                update.bind(2, &started.to_string())?;
                update.bind_boolean(3, Some(full))?;
                update.run()?;
            }
            Ok(Self {
                db,
                cycle,
                started,
                full,
                progress,
                checked: std::cell::Cell::new(0),
            })
        })
    }

    fn feed(&self, name: &str) -> Result<Feed> {
        let row = self
            .db
            .prepare(c"SELECT cycle,next,through,incomplete FROM message_feed WHERE name=?1")?;
        row.bind(1, name)?;
        if !row.next()? {
            return Ok(Feed::default());
        }
        Ok(Feed {
            cycle: row
                .text(0)
                .parse()
                .map_err(|_| "Invalid messaging checkpoint cycle.")?,
            next: row.text(1),
            through: row
                .text(2)
                .parse()
                .map_err(|_| "Invalid messaging checkpoint date.")?,
            incomplete: row.text(3) == "1",
        })
    }

    pub fn stream(
        &self,
        name: &str,
        cancelled: &dyn Fn() -> bool,
        mut fetch: impl FnMut(Option<&str>, Window) -> std::result::Result<Option<Batch>, PageError>,
    ) -> Result<bool> {
        let mut feed = self.feed(name)?;
        if feed.cycle == self.cycle && feed.next.is_empty() {
            return Ok(!feed.incomplete);
        }
        if feed.cycle != self.cycle {
            feed.cycle = self.cycle;
            feed.next.clear();
            feed.incomplete = false;
        }
        let window = Window {
            since: if self.full {
                0
            } else {
                feed.through.saturating_sub(OVERLAP)
            },
            until: self.started,
        };
        let mut rewound = false;
        loop {
            if cancelled() {
                return Err("Indexing stopped.".into());
            }
            let cursor = (!feed.next.is_empty()).then_some(feed.next.as_str());
            let batch = match fetch(cursor, window) {
                Ok(batch) => batch.unwrap_or_else(|| Batch {
                    incomplete: true,
                    ..Default::default()
                }),
                Err(PageError::ExpiredCursor) if cursor.is_some() && !rewound => {
                    // Replay this feed in the original window. Upserts make replay safe.
                    feed.next.clear();
                    feed.incomplete = false;
                    rewound = true;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if cancelled() {
                return Err("Indexing stopped.".into());
            }
            if batch
                .next
                .as_deref()
                .is_some_and(|next| next == feed.next || next.is_empty())
            {
                return Err("The provider repeated a message page.".into());
            }
            feed.incomplete |= batch.incomplete;
            feed.next = batch.next.clone().unwrap_or_default();
            if feed.next.is_empty() && !feed.incomplete {
                feed.through = self.started;
            }
            let checked = self.checked.get() + batch.entries.len() as u64;
            self.commit_page(name, &feed, batch)?;
            self.checked.set(checked);
            (self.progress)(checked);
            if feed.next.is_empty() {
                return Ok(!feed.incomplete);
            }
        }
    }

    fn commit_page(&self, name: &str, feed: &Feed, batch: Batch) -> Result<()> {
        self.db.transaction(|| {
            let save = self.db.prepare(c"INSERT INTO message (conversation,id,text,sender,location,sent,link,folded,seen)
                VALUES (?1,?2,?3,?4,?5,CAST(?6 AS INTEGER),?7,?8,CAST(?9 AS INTEGER))
                ON CONFLICT(conversation,id) DO UPDATE SET text=excluded.text,sender=excluded.sender,
                location=excluded.location,sent=excluded.sent,link=excluded.link,folded=excluded.folded,
                seen=CASE WHEN excluded.seen=0 THEN message.seen ELSE excluded.seen END
                WHERE text<>excluded.text OR sender<>excluded.sender OR location<>excluded.location
                OR sent<>excluded.sent OR link<>excluded.link OR folded IS NULL
                OR (excluded.seen<>0 AND seen<>excluded.seen)")?;
            let remove = self.db.prepare(c"DELETE FROM message WHERE conversation=?1 AND id=?2")?;
            let seen = if self.full { self.cycle } else { 0 }.to_string();
            save.bind(9, &seen)?;
            for item in batch.entries {
                match item {
                    Change::Save { conversation,id,text,sender,location,sent,link } => {
                        let folded = matching::fold(&format!("{text}\n{sender}\n{location}"));
                        for (index, value) in [conversation,id,text,sender,location,sent.to_string(),link,folded].iter().enumerate() {
                            save.bind(index as i32 + 1, value)?;
                        }
                        save.run()?;
                    }
                    Change::Remove { conversation, id } => {
                        remove.bind(1, &conversation)?;
                        remove.bind(2, &id)?;
                        remove.run()?;
                    }
                }
            }
            if !batch.threads.is_empty() {
                let note = self.db.prepare(c"INSERT INTO slack_thread VALUES (?1,?2,CAST(?3 AS INTEGER))
                    ON CONFLICT(conversation,parent) DO UPDATE SET seen=excluded.seen WHERE seen<>excluded.seen")?;
                note.bind(3, &self.cycle.to_string())?;
                for (conversation, parent) in batch.threads {
                    note.bind(1, &conversation)?;
                    note.bind(2, &parent)?;
                    note.run()?;
                }
            }
            let checkpoint = self.db.prepare(c"INSERT OR REPLACE INTO message_feed VALUES (?1,CAST(?2 AS INTEGER),?3,CAST(?4 AS INTEGER),?5)")?;
            checkpoint.bind(1, name)?;
            checkpoint.bind(2, &feed.cycle.to_string())?;
            checkpoint.bind(3, &feed.next)?;
            checkpoint.bind(4, &feed.through.to_string())?;
            checkpoint.bind_boolean(5, Some(feed.incomplete))?;
            checkpoint.run()
        })
    }

    pub fn slack_threads(&self, conversation: &str) -> Result<Vec<String>> {
        let row = self.db.prepare(c"SELECT parent FROM slack_thread WHERE conversation=?1 AND (?2=0 OR seen=CAST(?3 AS INTEGER))")?;
        row.bind(1, conversation)?;
        row.bind_boolean(2, Some(self.full))?;
        row.bind(3, &self.cycle.to_string())?;
        let mut threads = Vec::new();
        while row.next()? {
            threads.push(row.text(0));
        }
        Ok(threads)
    }

    pub fn reconcile(&self, conversation: &str) -> Result<()> {
        if self.full {
            let remove = self.db.prepare(
                c"DELETE FROM message WHERE conversation=?1 AND seen<>CAST(?2 AS INTEGER) AND sent<CAST(?3 AS INTEGER)",
            )?;
            remove.bind(1, conversation)?;
            remove.bind(2, &self.cycle.to_string())?;
            remove.bind(3, &self.started.to_string())?;
            remove.run()?;
        }
        Ok(())
    }

    pub fn finish(self, complete: bool) -> Result<u64> {
        self.db.transaction(|| {
            if self.full && complete {
                let prune_messages = self.db.prepare(c"DELETE FROM message WHERE seen<>CAST(?1 AS INTEGER) AND sent<CAST(?2 AS INTEGER)")?;
                prune_messages.bind(1, &self.cycle.to_string())?;
                prune_messages.bind(2, &self.started.to_string())?;
                prune_messages.run()?;
                for sql in [
                    c"DELETE FROM slack_thread WHERE seen<>CAST(?1 AS INTEGER)",
                    c"DELETE FROM message_feed WHERE cycle<>CAST(?1 AS INTEGER)",
                ] {
                    let prune = self.db.prepare(sql)?;
                    prune.bind(1, &self.cycle.to_string())?;
                    prune.run()?;
                }
            }
            let update = self.db.prepare(
                c"UPDATE message_sync SET started=0,
                last_full=CASE WHEN ?1=1 THEN ?2 ELSE last_full END WHERE id=1",
            )?;
            // A restricted conversation must never cause a new full crawl on every sync.
            update.bind_boolean(1, Some(self.full))?;
            update.bind(2, &self.started.to_string())?;
            update.run()?;
            if complete {
                storage_info::record_sync(self.db)?;
            }
            count(self.db)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn create() -> Self {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("indexer-chat-{}-{time}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            for name in ["index.db", "index.db-wal", "index.db-shm"] {
                let _ = fs::remove_file(self.0.join(name));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    fn add(batch: &mut Batch, id: &str, sent: u64) {
        batch.add(IndexedMessage {
            id,
            sent,
            conversation: "general",
            text: "Réunion",
            sender: "Laura",
            location: "General",
            link: "",
        });
    }

    fn ids(db: &Database) -> Vec<String> {
        let row = db.prepare(c"SELECT id FROM message ORDER BY id").unwrap();
        let mut ids = Vec::new();
        while row.next().unwrap() {
            ids.push(row.text(0));
        }
        ids
    }

    #[test]
    fn reopens_checkpoint_and_fetches_only_changes_after_backfill() {
        let directory = TestDirectory::create();
        let path = directory.0.join("index.db");
        {
            let db = Database::connect(&path, true).unwrap();
            db.execute(super::super::SCHEMA).unwrap();
            db.execute(c"INSERT INTO message VALUES ('general','stale','old','','',50,'')")
                .unwrap();
            initialize(&db).unwrap();
            let sync = Sync::begin(&db, 1_000, &|_| {}).unwrap();
            assert!(
                sync.stream("completed", &|| false, |_, _| Ok(Some(Batch::default())))
                    .unwrap()
            );
            let stopped = sync.stream("history", &|| false, |next, window| {
                assert_eq!((window.since, window.until), (0, 1_000));
                if next.is_some() {
                    return Err("interrupted".into());
                }
                let mut batch = Batch::default();
                add(&mut batch, "first", 900);
                batch.next = Some("page-2".into());
                Ok(Some(batch))
            });
            assert_eq!(stopped.unwrap_err(), "interrupted");
            assert_eq!(ids(&db), ["first", "stale"]);
        }
        let db = Database::connect(&path, true).unwrap();
        initialize(&db).unwrap();
        let resumed = Sync::begin(&db, 1_100, &|_| {}).unwrap();
        assert!(
            resumed
                .stream("completed", &|| false, |_, _| panic!(
                    "completed page repeated"
                ))
                .unwrap()
        );
        resumed
            .stream("history", &|| false, |next, window| {
                assert_eq!(next, Some("page-2"));
                assert_eq!((window.since, window.until), (0, 1_000));
                let mut batch = Batch::default();
                add(&mut batch, "second", 800);
                Ok(Some(batch))
            })
            .unwrap();
        assert_eq!(resumed.finish(true).unwrap(), 2);
        assert_eq!(ids(&db), ["first", "second"]);

        let next_run = Sync::begin(&db, 1_200, &|_| {}).unwrap();
        next_run
            .stream("history", &|| false, |next, window| {
                assert_eq!(next, None);
                assert_eq!((window.since, window.until), (880, 1_200));
                let mut batch = Batch::default();
                batch.remove("general", "first");
                add(&mut batch, "third", 1_130);
                Ok(Some(batch))
            })
            .unwrap();
        assert_eq!(next_run.finish(true).unwrap(), 2);
        assert_eq!(ids(&db), ["second", "third"]);
    }

    #[test]
    fn expired_cursor_replays_the_same_window_idempotently() {
        let db = Database::connect(Path::new(":memory:"), true).unwrap();
        db.execute(super::super::SCHEMA).unwrap();
        initialize(&db).unwrap();
        let sync = Sync::begin(&db, 1_000, &|_| {}).unwrap();
        let mut calls = Vec::new();
        sync.stream("history", &|| false, |next, window| {
            assert_eq!((window.since, window.until), (0, 1_000));
            calls.push(next.map(str::to_owned));
            if next == Some("expired") {
                return Err(PageError::ExpiredCursor);
            }
            let mut batch = Batch::default();
            if next.is_none() {
                add(&mut batch, "first", 850);
                batch.next = Some(if calls.len() == 1 { "expired" } else { "fresh" }.into());
            } else {
                add(&mut batch, "last", 780);
            }
            Ok(Some(batch))
        })
        .unwrap();
        assert_eq!(
            calls,
            [None, Some("expired".into()), None, Some("fresh".into())]
        );
        assert_eq!(sync.finish(true).unwrap(), 2);
        assert_eq!(ids(&db), ["first", "last"]);
    }
}
