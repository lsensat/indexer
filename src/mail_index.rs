use crate::{
    config::{self, OutlookScope},
    mail_filter::{Field, Query},
    outlook::{self, Message},
};
use crate::{sqlite::Database, storage_info::IndexSource};
use std::time::{Duration, Instant};
use std::{ffi::CStr, path::Path};

type Result<T> = std::result::Result<T, String>;

const SCHEMA: &CStr = c"
    PRAGMA journal_mode=WAL;
    PRAGMA foreign_keys=ON;
    PRAGMA secure_delete=ON;
    CREATE TABLE IF NOT EXISTS inbox (
        key TEXT PRIMARY KEY, label TEXT NOT NULL, store_id TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS mail (
        inbox_key TEXT NOT NULL REFERENCES inbox(key) ON DELETE CASCADE,
        entry_id TEXT NOT NULL, subject TEXT NOT NULL, sender TEXT NOT NULL,
        received_at REAL NOT NULL, folded TEXT NOT NULL, nested INTEGER NOT NULL DEFAULT 0,
        attachments INTEGER,
        PRIMARY KEY(inbox_key, entry_id)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS mail_by_date ON mail(inbox_key, received_at DESC);";

pub struct OutlookIndex {
    db: Database,
}

pub struct Search {
    pub messages: Vec<Message>,
    pub count: u64,
    pub capped: bool,
}

pub struct Refresh {
    pub count: u64,
    pub unavailable: usize,
    pub total: usize,
    pub changed: u64,
    pub removed: u64,
    pub folders: usize,
    pub accounts: Vec<(String, u64)>,
    pub skipped_folders: usize,
}

#[derive(Default)]
pub struct Changes {
    pub updated: u64,
    pub removed: u64,
}

pub fn database_path() -> Result<std::path::PathBuf> {
    Ok(config::data_directory()?.join(IndexSource::Outlook.filename()))
}

pub fn saved_counts(inboxes: &[String], scope: OutlookScope) -> Result<Vec<(String, u64)>> {
    let path = database_path()?;
    if path.try_exists().map_err(|error| error.to_string())? {
        OutlookIndex::open(&path, false)?.counts(inboxes, scope)
    } else {
        Ok(inboxes.iter().map(|name| (name.clone(), 0)).collect())
    }
}

pub fn prune_saved_index(inboxes: &[String]) -> Result<()> {
    let path = database_path()?;
    if path.try_exists().map_err(|error| error.to_string())? {
        OutlookIndex::open(&path, true)?.retain(inboxes)?;
    }
    Ok(())
}

pub unsafe fn refresh(
    inboxes: &[String],
    scope: OutlookScope,
    automatic: bool,
    cancelled: impl Fn() -> bool,
    mut progress: impl FnMut(usize, usize, u64),
) -> Result<Option<Refresh>> {
    let path = database_path()?;
    let total = inboxes.len();
    if inboxes.is_empty() && !path.try_exists().map_err(|error| error.to_string())? {
        return Ok(Some(Refresh {
            count: 0,
            unavailable: 0,
            total,
            changed: 0,
            removed: 0,
            folders: 0,
            accounts: Vec::new(),
            skipped_folders: 0,
        }));
    }
    let db = OutlookIndex::open(&path, true)?;
    db.retain(inboxes)?;
    let prune = db.db.prepare(c"DELETE FROM mail WHERE nested>?1")?;
    prune.bind_int(1, scope as i32)?;
    prune.run()?;
    let mut unavailable = 0;
    let mut completed = 0;
    let mut changed = 0;
    let mut removed = 0;
    let mut folders = 0;
    let mut skipped_folders = 0;
    let mut last_update = Instant::now();
    if !inboxes.is_empty() && !cancelled() {
        let stores = if automatic {
            let Ok(Some(stores)) = outlook::running_stores(inboxes, &cancelled) else {
                return Ok(None);
            };
            stores
        } else {
            outlook::configured_stores(inboxes, &cancelled).map_err(|_| {
                "Could not connect to classic Outlook. Open Outlook and save again.".to_owned()
            })?
        };
        for (index, store) in stores.into_iter().enumerate() {
            if cancelled() {
                break;
            }
            let mut scanned = 0;
            let indexed = store.and_then(|(store, label)| {
                outlook::index_account(&db, &store, &label, scope, &cancelled, || {
                    scanned += 1;
                    if last_update.elapsed() >= Duration::from_millis(250) {
                        progress(index, total, completed + scanned);
                        last_update = Instant::now();
                    }
                })
                .ok()
            });
            if let Some((changes, visited, skipped)) = indexed {
                completed += scanned;
                changed += changes.updated;
                removed += changes.removed;
                folders += visited;
                skipped_folders += skipped;
            } else {
                unavailable += 1;
            }
            if !cancelled() {
                progress(index + 1, total, completed);
            }
        }
    }
    db.db.execute(c"PRAGMA wal_checkpoint(TRUNCATE)")?;
    let accounts = db.counts(inboxes, scope)?;
    if total > 0 && unavailable == 0 && skipped_folders == 0 && !cancelled() {
        crate::storage_info::record_sync(&db.db)?;
    }
    Ok(Some(Refresh {
        count: accounts.iter().map(|(_, count)| count).sum(),
        unavailable,
        total,
        changed,
        removed,
        folders,
        accounts,
        skipped_folders,
    }))
}
impl OutlookIndex {
    pub fn open(path: &Path, write: bool) -> Result<Self> {
        let db = Database::connect(path, write)?;
        db.register_fold()?;
        if write {
            db.execute(SCHEMA)?;
            let columns = db.prepare(c"PRAGMA table_info(mail)")?;
            let mut has_nested = false;
            let mut has_attachments = false;
            while columns.next()? {
                match columns.text(1).as_str() {
                    "nested" => has_nested = true,
                    "attachments" => has_attachments = true,
                    _ => {}
                }
            }
            drop(columns);
            if !has_nested {
                db.execute(c"ALTER TABLE mail ADD COLUMN nested INTEGER NOT NULL DEFAULT 0")?;
            }
            if !has_attachments {
                db.execute(c"ALTER TABLE mail ADD COLUMN attachments INTEGER")?;
            }
        }
        Ok(Self { db })
    }

    pub fn retain(&self, inboxes: &[String]) -> Result<()> {
        let selected: Vec<_> = inboxes.iter().map(|name| name.to_lowercase()).collect();
        self.db.transaction(|| {
            let scan = self.db.prepare(c"SELECT key FROM inbox")?;
            let mut obsolete = Vec::new();
            while scan.next()? {
                let key = scan.text(0);
                if !selected.contains(&key) {
                    obsolete.push(key);
                }
            }
            let delete = self.db.prepare(c"DELETE FROM inbox WHERE key=?1")?;
            for key in obsolete {
                delete.bind(1, &key)?;
                delete.run()?;
            }
            Ok(())
        })?;
        let _ = self.db.execute(c"PRAGMA wal_checkpoint(TRUNCATE)");
        Ok(())
    }

    pub fn update_inbox(
        &self,
        label: &str,
        store_id: &str,
        visit: impl FnOnce(&mut dyn FnMut(&Message, OutlookScope) -> Result<()>) -> Result<bool>,
    ) -> Result<Changes> {
        let key = label.to_lowercase();
        self.db.transaction(|| {
            self.db.execute(c"CREATE TEMP TABLE IF NOT EXISTS seen_mail(entry_id TEXT PRIMARY KEY) WITHOUT ROWID; DELETE FROM seen_mail;")?;
            let delete = self.db.prepare(c"DELETE FROM inbox WHERE key=?1 AND store_id<>?2")?;
            delete.bind(1, &key)?;
            delete.bind(2, store_id)?;
            delete.run()?;
            let inbox = self.db.prepare(c"INSERT INTO inbox VALUES(?1,?2,?3) ON CONFLICT(key) DO UPDATE SET label=excluded.label WHERE inbox.label<>excluded.label")?;
            inbox.bind(1, &key)?;
            inbox.bind(2, label)?;
            inbox.bind(3, store_id)?;
            inbox.run()?;
            let mark = self.db.prepare(c"INSERT OR IGNORE INTO seen_mail VALUES(?1)")?;
            let insert = self.db.prepare(c"
                INSERT INTO mail(inbox_key,entry_id,subject,sender,received_at,folded,nested,attachments)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                ON CONFLICT(inbox_key,entry_id) DO UPDATE SET
                    subject=excluded.subject, sender=excluded.sender, received_at=excluded.received_at,
                    folded=excluded.folded, nested=excluded.nested,
                    attachments=coalesce(excluded.attachments,mail.attachments)
                WHERE mail.subject<>excluded.subject OR mail.sender<>excluded.sender
                    OR mail.received_at<>excluded.received_at OR mail.nested<>excluded.nested
                    OR (excluded.attachments IS NOT NULL AND mail.attachments IS NOT excluded.attachments)")?;
            insert.bind(1, &key)?;
            let mut changes = Changes::default();
            let complete = visit(&mut |mail, scope| {
                mark.bind(1, &mail.entry_id)?;
                mark.run()?;
                insert.bind(2, &mail.entry_id)?;
                insert.bind(3, &mail.subject)?;
                insert.bind(4, &mail.sender)?;
                insert.bind_real(5, mail.received_at)?;
                insert.bind(
                    6,
                    &format!(
                        "{}\n{}",
                        mail.subject.to_lowercase(),
                        mail.sender.to_lowercase()
                    ),
                )?;
                insert.bind_int(7, scope as i32)?;
                insert.bind_boolean(8, mail.has_attachments)?;
                insert.run()?;
                changes.updated += self.db.changes();
                Ok(())
            })?;
            if complete {
                let remove = self.db.prepare(c"DELETE FROM mail WHERE inbox_key=?1 AND entry_id NOT IN (SELECT entry_id FROM seen_mail)")?;
                remove.bind(1, &key)?;
                remove.run()?;
                changes.removed = self.db.changes();
            }
            Ok(changes)
        })
    }

    pub fn counts(&self, inboxes: &[String], scope: OutlookScope) -> Result<Vec<(String, u64)>> {
        let count = self
            .db
            .prepare(c"SELECT count(*) FROM mail WHERE inbox_key=?1 AND nested<=?2")?;
        count.bind_int(2, scope as i32)?;
        let mut totals = Vec::with_capacity(inboxes.len());
        for name in inboxes {
            count.bind(1, &name.to_lowercase())?;
            let value = if count.next()? {
                count.integer(0).max(0) as u64
            } else {
                0
            };
            totals.push((name.clone(), value));
            count.reset()?;
        }
        Ok(totals)
    }

    #[cfg(test)]
    fn search(
        &self,
        query: &str,
        inboxes: &[String],
        scope: OutlookScope,
        cancelled: impl Fn() -> bool,
    ) -> Result<Search> {
        self.search_filtered(&Query::parse(query), inboxes, scope, cancelled)
    }

    pub fn matching_outlook_messages(&self, message: &Message) -> Result<Vec<Message>> {
        let find = self.db.prepare(
            c"SELECT mail.entry_id, subject, sender, received_at, label, store_id
            FROM mail JOIN inbox ON inbox_key=inbox.key WHERE label=?1 COLLATE NOCASE AND subject=?2
            AND received_at BETWEEN CAST(?3 AS REAL) AND CAST(?4 AS REAL)
            ORDER BY received_at DESC LIMIT 20",
        )?;
        find.bind(1, &message.inbox)?;
        find.bind(2, &message.subject)?;
        find.bind(3, &(message.received_at - 0.0035).to_string())?;
        find.bind(4, &(message.received_at + 0.0035).to_string())?;
        let mut results = Vec::new();
        while find.next()? {
            results.push(Message::from_index(
                find.text(0),
                find.text(1),
                find.text(2),
                find.real(3),
                find.text(4),
                find.text(5),
            ));
        }
        Ok(results)
    }

    pub fn search_filtered(
        &self,
        query: &Query,
        inboxes: &[String],
        scope: OutlookScope,
        cancelled: impl Fn() -> bool,
    ) -> Result<Search> {
        let count = self
            .counts(inboxes, scope)?
            .iter()
            .map(|(_, count)| count)
            .sum();
        let terms = query.terms();
        let fields = query.metadata_terms();
        if fields.has_recipient_filters()
            || (query.filters.field == Field::Body && !terms.is_empty())
        {
            return Ok(Search {
                messages: Vec::new(),
                count,
                capped: false,
            });
        }
        let find = self.db.prepare(
            c"
            SELECT mail.entry_id, subject, sender, received_at, label, store_id, attachments
            FROM mail JOIN inbox ON inbox_key=inbox.key
            WHERE inbox_key=?1 AND nested<=?3
              AND (?2='' OR instr(indexer_fold(CASE ?4
                        WHEN 1 THEN substr(folded,1,instr(folded,char(10))-1)
                        WHEN 2 THEN substr(folded,instr(folded,char(10))+1) ELSE folded END), ?2)>0)
              AND received_at BETWEEN ?5 AND ?6 AND (?7 IS NULL OR attachments=?7)
            ORDER BY received_at DESC LIMIT ?8",
        )?;
        let check_terms = terms.len() > 1 || terms.iter().any(|term| term.quoted);
        let (fragment, field) = if terms.is_empty() && !fields.subject.is_empty() {
            (
                crate::mail_filter::metadata_fragment(&fields.subject),
                Field::Subject,
            )
        } else if terms.is_empty() && !fields.sender.is_empty() {
            (
                crate::mail_filter::metadata_fragment(&fields.sender),
                Field::Sender,
            )
        } else {
            (
                crate::mail_filter::metadata_fragment(&terms),
                query.filters.field,
            )
        };
        find.bind(2, fragment)?;
        let row_limit = if check_terms || fields.has_filters() {
            -1
        } else {
            (crate::outlook::LIMIT + 1) as i32
        };
        find.bind_int(8, row_limit)?;
        find.bind_int(3, scope as i32)?;
        find.bind_int(4, field as i32)?;
        let (from, to) = query
            .filters
            .received
            .bounds()
            .unwrap_or((-f64::MAX, f64::MAX));
        find.bind_real(5, from)?;
        find.bind_real(6, to)?;
        find.bind_boolean(7, query.filters.attachments.required())?;
        let mut messages = Vec::new();
        let mut capped = false;
        for name in inboxes {
            find.bind(1, &name.to_lowercase())?;
            let mut found = 0;
            while found <= crate::outlook::LIMIT && !cancelled() && find.next()? {
                let subject = find.text(1);
                let sender = find.text(2);
                if (check_terms
                    && !crate::mail_filter::metadata_matches(
                        &terms,
                        query.filters.field,
                        &subject,
                        &sender,
                    ))
                    || !fields.matches(&subject, &sender, "", "")
                {
                    continue;
                }
                messages.push(
                    Message::from_index(
                        find.text(0),
                        subject,
                        sender,
                        find.real(3),
                        find.text(4),
                        find.text(5),
                    )
                    .with_attachments(find.boolean(6)),
                );
                found += 1;
            }
            find.reset()?;
            messages.sort_by(|a, b| b.received_at.total_cmp(&a.received_at));
            capped |= messages.len() > crate::outlook::LIMIT;
            messages.truncate(crate::outlook::LIMIT);
        }
        Ok(Search {
            messages,
            count,
            capped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, subject: &str) -> Message {
        Message::from_index(
            id.into(),
            subject.into(),
            "María".into(),
            46_000.0,
            String::new(),
            String::new(),
        )
    }

    #[test]
    fn local_search_is_scoped_and_cancelled_snapshots_preserve_previous_results() {
        let db = OutlookIndex::open(Path::new(":memory:"), true).unwrap();
        let work = vec!["WORK".into()];
        db.update_inbox("Work", "store1", |add| {
            add(&message("one", "Old invoice"), OutlookScope::Inbox)?;
            Ok(true)
        })
        .unwrap();
        db.update_inbox("Private", "store2", |add| {
            add(&message("two", "Private invoice"), OutlookScope::Inbox)?;
            Ok(true)
        })
        .unwrap();
        let results = db
            .search("MARÍA", &work, OutlookScope::Inbox, || false)
            .unwrap();
        assert_eq!(results.count, 1);
        assert_eq!(results.messages[0].subject, "Old invoice");
        assert!(
            db.update_inbox("Work", "store1", |add| {
                add(&message("three", "Incomplete invoice"), OutlookScope::Inbox)?;
                Err("cancelled".into())
            })
            .is_err()
        );
        assert_eq!(
            db.search("invoi", &work, OutlookScope::Inbox, || false)
                .unwrap()
                .messages[0]
                .entry_id,
            "one"
        );
        db.update_inbox("Work", "store1", |add| {
            add(&message("three", "Latest invoice"), OutlookScope::Inbox)?;
            Ok(true)
        })
        .unwrap();
        assert_eq!(
            db.search("invoi", &work, OutlookScope::Inbox, || false)
                .unwrap()
                .messages[0]
                .entry_id,
            "three"
        );
        db.retain(&work).unwrap();
        assert_eq!(
            db.counts(&["Private".into()], OutlookScope::Inbox).unwrap()[0].1,
            0
        );
    }

    #[test]
    fn sync_only_rewrites_changes_and_accounts_for_subfolders() {
        let db = OutlookIndex::open(Path::new(":memory:"), true).unwrap();
        let refresh = |change: bool| {
            db.update_inbox("Work", "store1", |add| {
                add(&message("one", "Invoice"), OutlookScope::Inbox)?;
                add(
                    &message("two", if change { "Updated" } else { "Original" }),
                    OutlookScope::InboxTree,
                )?;
                add(
                    &message(if change { "four" } else { "three" }, "Delivery"),
                    OutlookScope::Inbox,
                )?;
                add(&message("five", "Archived invoice"), OutlookScope::Account)?;
                Ok(true)
            })
            .unwrap()
        };
        assert_eq!(refresh(false).updated, 4);
        assert_eq!(refresh(false).updated, 0);
        let changed = refresh(true);
        assert_eq!((changed.updated, changed.removed), (2, 1));
        let work = vec!["Work".into()];
        assert_eq!(db.counts(&work, OutlookScope::Inbox).unwrap()[0].1, 2);
        assert_eq!(db.counts(&work, OutlookScope::InboxTree).unwrap()[0].1, 3);
        assert_eq!(
            db.counts(&work, OutlookScope::Account).unwrap(),
            [("Work".into(), 4)]
        );
        assert!(
            db.search("Updated", &work, OutlookScope::Inbox, || false)
                .unwrap()
                .messages
                .is_empty()
        );
        assert_eq!(
            db.search("Updated", &work, OutlookScope::InboxTree, || false)
                .unwrap()
                .messages[0]
                .entry_id,
            "two"
        );
        assert_eq!(
            db.search("Archived", &work, OutlookScope::Account, || false)
                .unwrap()
                .messages[0]
                .entry_id,
            "five"
        );
        let partial = db
            .update_inbox("Work", "store1", |add| {
                add(&message("one", "Invoice"), OutlookScope::Inbox)?;
                Ok(false)
            })
            .unwrap();
        assert_eq!(partial.removed, 0);
        assert_eq!(db.counts(&work, OutlookScope::Account).unwrap()[0].1, 4);
    }

    #[test]
    fn on_disk_index_remains_searchable_during_a_refresh() {
        let id = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap();
        let path = std::env::temp_dir().join(format!("indexer-{id:?}.sqlite3"));
        {
            let writer = OutlookIndex::open(&path, true).unwrap();
            writer
                .update_inbox("Work", "store1", |add| {
                    add(&message("one", "Ecoembes invoice"), OutlookScope::Account)?;
                    Ok(true)
                })
                .unwrap();
            writer
                .update_inbox("Work", "store1", |add| {
                    add(&message("two", "Incoming statement"), OutlookScope::Account)?;
                    let reader = OutlookIndex::open(&path, false)?;
                    let result = reader.search(
                        "ecoembes",
                        &["Work".into()],
                        OutlookScope::Account,
                        || false,
                    )?;
                    assert_eq!(result.messages[0].entry_id, "one");
                    Ok(true)
                })
                .unwrap();
            let reader = OutlookIndex::open(&path, false).unwrap();
            let result = reader
                .search("ecoembes", &["Work".into()], OutlookScope::Account, || {
                    false
                })
                .unwrap();
            assert!(result.messages.is_empty());
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn outlook_filters_apply_before_limiting_the_result_rows() {
        let db = OutlookIndex::open(Path::new(":memory:"), true).unwrap();
        let (_, now) = crate::mail_filter::Received::LastWeek.bounds().unwrap();
        let sample = |id, days, attached| {
            Message::from_index(
                id,
                "Factura de Ecoembes".into(),
                "María".into(),
                now - days,
                "Work".into(),
                "store1".into(),
            )
            .with_attachments(attached)
        };
        db.update_inbox("Work", "store1", |add| {
            add(
                &sample("recent".into(), 4.0, Some(true)),
                OutlookScope::Account,
            )?;
            add(
                &sample("old".into(), 8.0, Some(true)),
                OutlookScope::Account,
            )?;
            add(
                &sample("missing".into(), 4.0, Some(false)),
                OutlookScope::Account,
            )?;
            add(&sample("unknown".into(), 4.0, None), OutlookScope::Account)?;
            Ok(true)
        })
        .unwrap();
        let inboxes = ["Work".into()];
        let search = |text| {
            db.search_filtered(&Query::parse(text), &inboxes, OutlookScope::Account, || {
                false
            })
            .unwrap()
        };
        let matches = search("Ecoembes in subject, last week, with attachments");
        assert_eq!(matches.messages.len(), 1);
        assert_eq!(matches.messages[0].entry_id, "recent");
        assert!(
            search("Ecoembes in sender, last week, with attachments")
                .messages
                .is_empty()
        );
        assert!(
            search("Ecoembes in body, last week, with attachments")
                .messages
                .is_empty()
        );
        assert_eq!(
            search("Ecoembes, last week, without attachments").messages[0].entry_id,
            "missing"
        );
        assert_eq!(
            search("subject: ecoembes from: maría last week with attachments").messages[0].entry_id,
            "recent"
        );
        assert_eq!(
            search("subject: ecoémbes from: maria last week with attachments").messages[0].entry_id,
            "recent"
        );
        assert!(!search("in sender, maria").messages.is_empty());
        assert!(search("subject: ecoembes from: alex").messages.is_empty());
        assert!(search("to: maría").messages.is_empty());
    }

    #[test]
    fn quoted_phrases_filter_local_results_before_capping() {
        let db = OutlookIndex::open(Path::new(":memory:"), true).unwrap();
        db.update_inbox("Work", "store1", |add| {
            for index in 0..=crate::outlook::LIMIT {
                let message = Message::from_index(
                    index.to_string(),
                    "Annual invoice reviewed".into(),
                    "María".into(),
                    46_000.0 + index as f64,
                    "Work".into(),
                    "store1".into(),
                );
                add(&message, OutlookScope::Account)?;
            }
            let exact = Message::from_index(
                "exact".into(),
                "Annual invoice review".into(),
                "María".into(),
                45_999.0,
                "Work".into(),
                "store1".into(),
            );
            add(&exact, OutlookScope::Account)?;
            Ok(true)
        })
        .unwrap();
        let matches = db
            .search_filtered(
                &Query::parse("annual \"invoice review\" in subject"),
                &["Work".into()],
                OutlookScope::Account,
                || false,
            )
            .unwrap();
        assert_eq!(matches.messages.len(), 1);
        assert_eq!(matches.messages[0].entry_id, "exact");
        assert!(!matches.capped);
        let mut query = Query::parse("maría review annual");
        let search = |query: &Query| {
            db.search_filtered(query, &["Work".into()], OutlookScope::Account, || false)
                .unwrap()
        };
        assert!(!search(&query).messages.is_empty());
        query.match_mode = crate::mail_filter::MatchMode::ExactPhrase;
        assert!(search(&query).messages.is_empty());
    }
}
