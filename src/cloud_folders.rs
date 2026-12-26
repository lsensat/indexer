use crate::{
    config::{self, InstalledApp},
    files::{self, FileMatch},
    matching,
    sqlite::Database,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows::Storage::Provider::StorageProviderSyncRootManager;
use windows::Win32::{
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

type Result<T> = std::result::Result<T, String>;
pub type Preferences = BTreeMap<Provider, FolderPreference>;
const REFRESH_INTERVAL: Duration = Duration::from_secs(120);
const SCHEMA: &std::ffi::CStr = c"
PRAGMA journal_mode=WAL;
PRAGMA secure_delete=ON;
CREATE TABLE IF NOT EXISTS root (
    key TEXT PRIMARY KEY, provider TEXT NOT NULL, updated INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS file (
    root TEXT NOT NULL, path TEXT NOT NULL, name TEXT NOT NULL,
    modified INTEGER NOT NULL, created INTEGER NOT NULL, sort_date INTEGER NOT NULL,
    PRIMARY KEY (root,path)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS file_date ON file(root,sort_date DESC);";

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    OneDrive,
    GoogleDrive,
    Dropbox,
    Box,
    ICloud,
}

impl Provider {
    pub const ALL: [Self; 5] = [
        Self::OneDrive,
        Self::GoogleDrive,
        Self::Dropbox,
        Self::Box,
        Self::ICloud,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::OneDrive => "OneDrive",
            Self::GoogleDrive => "Google Drive",
            Self::Dropbox => "Dropbox",
            Self::Box => "Box",
            Self::ICloud => "iCloud",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::OneDrive => "one_drive",
            Self::GoogleDrive => "google_drive",
            Self::Dropbox => "dropbox",
            Self::Box => "box",
            Self::ICloud => "i_cloud",
        }
    }

    fn identify(value: &str) -> Option<Self> {
        let name = value.to_ascii_lowercase();
        if name.contains("onedrive") || name.contains("skydrive") {
            Some(Self::OneDrive)
        } else if name.contains("googledrive")
            || name.contains("google drive")
            || name.contains("drivefs")
        {
            Some(Self::GoogleDrive)
        } else if name.contains("dropbox") {
            Some(Self::Dropbox)
        } else if name == "box"
            || name.contains("box drive")
            || name.starts_with("box!")
            || name.starts_with("boxfs")
            || name.starts_with("box.box")
            || name.starts_with("boxinc")
        {
            Some(Self::Box)
        } else if name.contains("icloud") {
            Some(Self::ICloud)
        } else {
            None
        }
    }

    pub fn installed(self, apps: &[InstalledApp]) -> bool {
        apps.iter().any(|app| {
            Self::identify(&app.name) == Some(self) || Self::identify(&app.id) == Some(self)
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderPreference {
    pub enabled: bool,
    pub folder: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Root {
    provider: Provider,
    path: PathBuf,
    key: PathBuf,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Snapshot {
    detected: Vec<Root>,
    roots: Vec<Root>,
    preferences: Preferences,
}

fn path_key(path: &Path) -> PathBuf {
    let path = path.to_string_lossy();
    PathBuf::from(
        path.strip_prefix(r"\\?\")
            .unwrap_or(&path)
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
            .replace('/', "\\"),
    )
}

pub fn valid_folder(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && path
            .components()
            .any(|item| matches!(item, Component::Normal(_)))
        && !path
            .components()
            .any(|item| matches!(item, Component::ParentDir))
}

impl Snapshot {
    fn new(detected: Vec<Root>, preferences: Preferences) -> Self {
        let mut roots = detected.clone();
        for (&provider, preference) in &preferences {
            if let Some(path) = preference.folder.as_ref().filter(|path| valid_folder(path)) {
                add_root(&mut roots, provider, path.clone());
            }
        }
        Self {
            detected,
            roots,
            preferences,
        }
    }

    fn enabled(&self, provider: Provider) -> bool {
        self.preferences
            .get(&provider)
            .is_some_and(|preference| preference.enabled)
    }

    pub fn has_roots(&self) -> bool {
        !self.roots.is_empty()
    }

    pub fn allows(&self, path: &Path) -> bool {
        if self.roots.is_empty() {
            return true;
        }
        let key = path_key(path);
        self.roots
            .iter()
            .filter(|root| key.starts_with(&root.key))
            .max_by_key(|root| (root.key.components().count(), !self.enabled(root.provider)))
            .is_none_or(|root| self.enabled(root.provider))
    }

    fn has_exclusion_within(&self, root: &Root) -> bool {
        self.roots
            .iter()
            .any(|other| other.key.starts_with(&root.key) && !self.enabled(other.provider))
    }

    pub fn folders(&self, provider: Provider) -> Vec<&Path> {
        self.roots
            .iter()
            .filter(|root| root.provider == provider)
            .map(|root| root.path.as_path())
            .collect()
    }
}

fn add_root(roots: &mut Vec<Root>, provider: Provider, path: PathBuf) {
    if !valid_folder(&path) {
        return;
    }
    let key = path_key(&path);
    if !roots
        .iter()
        .any(|root| root.provider == provider && root.key == key)
    {
        roots.push(Root {
            provider,
            path,
            key,
        });
    }
}

fn detect() -> Vec<Root> {
    let mut roots = Vec::new();
    if let Ok(registered) = StorageProviderSyncRootManager::GetCurrentSyncRoots() {
        for root in registered {
            if let Some(provider) = root
                .Id()
                .ok()
                .and_then(|id| Provider::identify(&id.to_string()))
                .or_else(|| {
                    root.DisplayNameResource()
                        .ok()
                        .and_then(|name| Provider::identify(&name.to_string()))
                })
                && let Ok(path) = root.Path().and_then(|path| path.Path())
            {
                add_root(&mut roots, provider, PathBuf::from(path.to_os_string()));
            }
        }
    }
    for variable in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Some(path) = std::env::var_os(variable) {
            add_root(&mut roots, Provider::OneDrive, path.into());
        }
    }
    for variable in ["APPDATA", "LOCALAPPDATA"] {
        let info =
            std::env::var_os(variable).map(|root| PathBuf::from(root).join("Dropbox/info.json"));
        if let Some(info) = info
            && let Ok(metadata) = info.metadata()
            && metadata.len() < 128 * 1024
            && let Ok(data) = fs::read(info)
            && let Ok(accounts) =
                serde_json::from_slice::<BTreeMap<String, serde_json::Value>>(&data)
        {
            for account in accounts.values() {
                if let Some(path) = account["path"].as_str() {
                    add_root(&mut roots, Provider::Dropbox, path.into());
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        for (provider, name) in [
            (Provider::OneDrive, "OneDrive"),
            (Provider::GoogleDrive, "Google Drive"),
            (Provider::Dropbox, "Dropbox"),
            (Provider::Box, "Box"),
            (Provider::ICloud, "iCloudDrive"),
        ] {
            let path = home.join(name);
            if path.is_dir() {
                add_root(&mut roots, provider, path);
            }
        }
    }
    roots.sort_by(|a, b| (&a.provider, &a.key).cmp(&(&b.provider, &b.key)));
    roots
}

fn database(write: bool) -> Result<Database> {
    let dir = config::data_directory()?;
    if write {
        fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    }
    let db = Database::connect(
        &dir.join(crate::storage_info::IndexSource::CloudFolders.filename()),
        write,
    )?;
    if write {
        db.execute(SCHEMA)?;
        db.execute(c"CREATE TEMP TABLE IF NOT EXISTS seen(path TEXT PRIMARY KEY) WITHOUT ROWID")?;
    }
    Ok(db)
}

#[derive(Clone, Debug, Default)]
pub struct FolderStatus {
    pub indexed: u64,
    pub incomplete: bool,
}

pub type Status = BTreeMap<Provider, FolderStatus>;

pub struct Worker {
    snapshot: Arc<RwLock<Arc<Snapshot>>>,
    generation: Arc<AtomicU64>,
    revision: Arc<AtomicU64>,
    requests: mpsc::Sender<Option<(u64, Preferences)>>,
}

impl Worker {
    /// `None` while the settings are unreadable: the saved index is left alone.
    pub fn start(
        preferences: Option<Preferences>,
        notify: impl Fn(Status, bool) + Send + 'static,
    ) -> Self {
        let mut known = preferences.is_some();
        let preferences = preferences.unwrap_or_default();
        let snapshot = Arc::new(RwLock::new(Arc::new(Snapshot::new(
            Vec::new(),
            preferences.clone(),
        ))));
        let current = Arc::clone(&snapshot);
        let generation = Arc::new(AtomicU64::new(0));
        let active = Arc::clone(&generation);
        let revision = Arc::new(AtomicU64::new(0));
        let updated = Arc::clone(&revision);
        let (requests, receive) = mpsc::channel::<Option<(u64, Preferences)>>();
        std::thread::spawn(move || {
            let winrt = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
            let (mut id, mut preferences) = (0, preferences);
            loop {
                let fresh = Arc::new(Snapshot::new(detect(), preferences.clone()));
                let cancelled = || active.load(Ordering::Acquire) != id;
                if !cancelled() {
                    let mut state = current.write().unwrap();
                    if !cancelled() && **state != *fresh {
                        *state = Arc::clone(&fresh);
                        updated.fetch_add(1, Ordering::Release);
                    }
                }
                if known && !cancelled() {
                    if fresh.roots.iter().any(|root| fresh.enabled(root.provider)) {
                        notify(stored_status(), true);
                    }
                    let status = refresh(&fresh, cancelled).unwrap_or_else(|_| {
                        let mut status = stored_status();
                        for (&provider, folder) in &fresh.preferences {
                            if folder.enabled {
                                status.entry(provider).or_default().incomplete = true;
                            }
                        }
                        status
                    });
                    if !cancelled() {
                        updated.fetch_add(1, Ordering::Release);
                        notify(status, false);
                    }
                }
                match receive.recv_timeout(REFRESH_INTERVAL) {
                    Ok(Some((next, config))) => {
                        id = next;
                        preferences = config;
                        known = true;
                    }
                    Ok(None) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            if winrt {
                unsafe {
                    RoUninitialize();
                }
            }
        });
        Self {
            snapshot,
            generation,
            revision,
            requests,
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.snapshot.read().unwrap())
    }

    pub fn shared(&self) -> (Arc<RwLock<Arc<Snapshot>>>, Arc<AtomicU64>) {
        (Arc::clone(&self.snapshot), Arc::clone(&self.revision))
    }

    pub fn sync_now(&self) {
        let _ = self.requests.send(None);
    }

    pub fn configure(&self, preferences: Preferences) {
        let id = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let mut state = self.snapshot.write().unwrap();
        *state = Arc::new(Snapshot::new(state.detected.clone(), preferences.clone()));
        self.revision.fetch_add(1, Ordering::Release);
        let _ = self.requests.send(Some((id, preferences)));
    }
}

fn root_id(root: &Root) -> String {
    format!("{}:{}", root.provider.key(), root.key.display())
}

fn refresh(snapshot: &Snapshot, cancelled: impl Fn() -> bool) -> Result<Status> {
    let enabled = snapshot
        .roots
        .iter()
        .any(|root| snapshot.allows(&root.path));
    let exists = config::data_directory()?
        .join(crate::storage_info::IndexSource::CloudFolders.filename())
        .is_file();
    if !enabled && !exists {
        return Ok(Status::new());
    }
    let db = database(true)?;
    let incomplete = refresh_index(&db, snapshot, &cancelled)?;
    let mut status = stored_status();
    for provider in incomplete {
        status.entry(provider).or_default().incomplete = true;
    }
    Ok(status)
}

fn refresh_index(
    db: &Database,
    snapshot: &Snapshot,
    cancelled: &impl Fn() -> bool,
) -> Result<HashSet<Provider>> {
    let enabled: Vec<_> = snapshot
        .roots
        .iter()
        .filter(|root| snapshot.allows(&root.path))
        .collect();
    let retain: HashSet<_> = enabled.iter().map(|root| root_id(root)).collect();
    let existing = {
        let row = db.prepare(c"SELECT key FROM root")?;
        let mut paths = Vec::new();
        while row.next()? {
            paths.push(row.text(0));
        }
        paths
    };
    let mut removed = false;
    for key in existing.into_iter().filter(|key| !retain.contains(key)) {
        if cancelled() {
            return Ok(HashSet::new());
        }
        db.transaction(|| {
            let files = db.prepare(c"DELETE FROM file WHERE root=?1")?;
            files.bind(1, &key)?;
            files.run()?;
            let root = db.prepare(c"DELETE FROM root WHERE key=?1")?;
            root.bind(1, &key)?;
            root.run()
        })?;
        removed = true;
    }
    for root in &enabled {
        if cancelled() {
            return Ok(HashSet::new());
        }
        if snapshot.has_exclusion_within(root) {
            removed |= purge_excluded_paths(db, snapshot, root, cancelled)?;
        }
    }
    let free_pages = db.prepare(c"PRAGMA freelist_count")?;
    let has_free_pages = free_pages.next()? && free_pages.text(0) != "0";
    drop(free_pages);
    if !cancelled() && (removed || (enabled.is_empty() && has_free_pages)) {
        db.execute(c"VACUUM; PRAGMA wal_checkpoint(TRUNCATE)")?;
    }
    let mut incomplete = HashSet::new();
    for root in enabled {
        if cancelled() {
            break;
        }
        if index_root(db, snapshot, root, cancelled).is_err() {
            incomplete.insert(root.provider);
        }
    }
    Ok(incomplete)
}

fn purge_excluded_paths(
    db: &Database,
    snapshot: &Snapshot,
    root: &Root,
    cancelled: &impl Fn() -> bool,
) -> Result<bool> {
    let mut removed = false;
    db.transaction(|| {
        db.execute(c"DELETE FROM seen")?;
        let key = root_id(root);
        let rows = db.prepare(c"SELECT path FROM file WHERE root=?1")?;
        rows.bind(1, &key)?;
        let mark = db.prepare(c"INSERT OR IGNORE INTO seen VALUES(?1)")?;
        while rows.next()? {
            if cancelled() {
                return Err("Cloud folder indexing stopped.".into());
            }
            let path = rows.text(0);
            if !snapshot.allows(Path::new(&path)) {
                mark.bind(1, &path)?;
                mark.run()?;
                removed = true;
            }
        }
        if removed {
            let delete =
                db.prepare(c"DELETE FROM file WHERE root=?1 AND path IN (SELECT path FROM seen)")?;
            delete.bind(1, &key)?;
            delete.run()?;
        }
        Ok(())
    })?;
    Ok(removed)
}

fn index_root(
    db: &Database,
    snapshot: &Snapshot,
    root: &Root,
    cancelled: &impl Fn() -> bool,
) -> Result<()> {
    let key = root_id(root);
    let canonical_root = fs::canonicalize(&root.path).map_err(|e| e.to_string())?;
    if !snapshot.allows(&root.path) || !snapshot.allows(&canonical_root) {
        return Err("This cloud folder is excluded.".into());
    }
    let canonical_key = path_key(&canonical_root);
    let check_paths = snapshot.has_exclusion_within(root);
    let mut queue = VecDeque::from([root.path.clone()]);
    let mut junctions = HashSet::from([canonical_key.clone()]);
    let mut complete = true;
    db.transaction(|| {
        db.execute(c"DELETE FROM seen")?;
        let seen = db.prepare(c"INSERT OR IGNORE INTO seen VALUES(?1)")?;
        let write = db.prepare(c"INSERT INTO file VALUES (?1,?2,?3,CAST(?4 AS INTEGER),CAST(?5 AS INTEGER),CAST(?6 AS INTEGER))
            ON CONFLICT(root,path) DO UPDATE SET name=excluded.name, modified=excluded.modified,
            created=excluded.created, sort_date=excluded.sort_date
            WHERE file.modified<>excluded.modified OR file.created<>excluded.created OR file.name<>excluded.name")?;
        write.bind(1, &key)?;
        while let Some(folder) = queue.pop_front() {
            if cancelled() {
                return Err("Cloud folder indexing stopped.".into());
            }
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(_) => {
                    complete = false;
                    continue;
                }
            };
            for entry in entries {
                if cancelled() {
                    return Err("Cloud folder indexing stopped.".into());
                }
                let Ok(entry) = entry else {
                    complete = false;
                    continue;
                };
                let path = entry.path();
                if check_paths && !snapshot.allows(&path) {
                    continue;
                }
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => {
                        complete = false;
                        continue;
                    }
                };
                if metadata.is_symlink() {
                    continue;
                }
                if metadata.is_dir() {
                    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                        let Ok(canonical) = fs::canonicalize(&path) else {
                            complete = false;
                            continue;
                        };
                        let child = path_key(&canonical);
                        if !child.starts_with(&canonical_key)
                            || !snapshot.allows(&canonical)
                            || !junctions.insert(child)
                        {
                            continue;
                        }
                    }
                    queue.push_back(path);
                } else if metadata.is_file() {
                    let Some(path) = path.to_str() else { continue };
                    if let Some(name) = entry.file_name().to_str() {
                        let modified = metadata.last_write_time();
                        let created = metadata.creation_time();
                        let sort_date = if modified != 0 { modified } else { created };
                        seen.bind(1, path)?;
                        seen.run()?;
                        for (index, value) in [
                            path,
                            &matching::fold(name),
                            &modified.to_string(),
                            &created.to_string(),
                            &sort_date.to_string(),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            write.bind(index as i32 + 2, value)?;
                        }
                        write.run()?;
                    }
                }
            }
        }
        if complete {
            let remove = db.prepare(
                c"DELETE FROM file WHERE root=?1 AND path NOT IN (SELECT path FROM seen)",
            )?;
            remove.bind(1, &key)?;
            remove.run()?;
        }
        let save = db.prepare(c"INSERT OR REPLACE INTO root VALUES (?1,?2,CAST(?3 AS INTEGER))")?;
        save.bind(1, &key)?;
        save.bind(2, root.provider.key())?;
        let updated = if complete {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        } else {
            0
        };
        save.bind(3, &updated.to_string())?;
        save.run()?;
        if complete {
            crate::storage_info::record_sync(db)?;
        }
        Ok(())
    })?;
    if complete {
        Ok(())
    } else {
        Err("Some folders were unavailable.".into())
    }
}

pub fn stored_status() -> Status {
    let mut status = Status::new();
    let Ok(db) = database(false) else {
        return status;
    };
    let Ok(row) = db.prepare(c"SELECT provider,count(file.path),min(updated) FROM root LEFT JOIN file ON file.root=root.key GROUP BY provider") else { return status };
    while row.next().unwrap_or(false) {
        let name = row.text(0);
        if let Some(provider) = Provider::ALL
            .into_iter()
            .find(|provider| provider.key() == name)
        {
            status.insert(
                provider,
                FolderStatus {
                    indexed: row.text(1).parse().unwrap_or(0),
                    incomplete: row.text(2) == "0",
                },
            );
        }
    }
    status
}

pub fn search(
    snapshot: &Snapshot,
    query: &str,
    days: u16,
    documents_only: bool,
    cancelled: &impl Fn() -> bool,
) -> Vec<FileMatch> {
    let mut results = Vec::new();
    if !snapshot
        .roots
        .iter()
        .any(|root| snapshot.enabled(root.provider))
    {
        return results;
    }
    let Ok(db) = database(false) else {
        return results;
    };
    let Ok(row) = db.prepare(c"SELECT path,modified,created FROM file
        WHERE root=?1 AND sort_date>=CAST(?2 AS INTEGER) AND instr(name,?3)>0 ORDER BY sort_date DESC") else { return results };
    let since = if query.is_empty() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        (now.saturating_sub(u64::from(days) * 86400) + 11_644_473_600) * 10_000_000
    } else {
        0
    };
    let query = matching::fold(query);
    let prefix = query
        .split(|c: char| c == '*' || c.is_whitespace())
        .max_by_key(|term| term.len())
        .unwrap_or_default();
    if row
        .bind(2, &since.to_string())
        .and_then(|_| row.bind(3, prefix))
        .is_err()
    {
        return results;
    }
    for root in snapshot
        .roots
        .iter()
        .filter(|root| snapshot.enabled(root.provider))
    {
        if row.bind(1, &root_id(root)).is_err() {
            break;
        }
        read_matches(
            &row,
            snapshot,
            &query,
            documents_only,
            cancelled,
            &mut results,
        );
    }
    results
}

fn read_matches(
    row: &crate::sqlite::Statement<'_>,
    snapshot: &Snapshot,
    query: &str,
    documents_only: bool,
    cancelled: &impl Fn() -> bool,
    results: &mut Vec<FileMatch>,
) {
    let mut count = 0;
    while count < files::MAX_WILDCARD_RESULTS && !cancelled() && row.next().unwrap_or(false) {
        let path = PathBuf::from(row.text(0));
        if snapshot.allows(&path)
            && (!documents_only || files::is_document(&path))
            && files::contains_name(&path, query)
        {
            let date = |column| {
                row.text(column)
                    .parse::<u64>()
                    .ok()
                    .filter(|&value| value != 0)
            };
            results.push(FileMatch::new(path, date(1), date(2)));
            count += 1;
        }
    }
    let _ = row.reset();
}

#[cfg(test)]
mod tests {
    use super::*;
    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "indexer-cloud-test-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn database(&self) -> Database {
            let db = Database::connect(&self.0.join("test.sqlite"), true).unwrap();
            db.execute(SCHEMA).unwrap();
            db.execute(c"CREATE TEMP TABLE seen(path TEXT PRIMARY KEY) WITHOUT ROWID")
                .unwrap();
            db
        }
    }

    impl Drop for TestFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cloud_index_tracks_renames_and_deletions() {
        let folder = TestFolder::new();
        let db = folder.database();
        let sync = folder.0.join("sync");
        fs::create_dir(&sync).unwrap();
        let mut roots = Vec::new();
        add_root(&mut roots, Provider::OneDrive, sync.clone());
        let snapshot = Snapshot::new(
            roots,
            [(
                Provider::OneDrive,
                FolderPreference {
                    enabled: true,
                    folder: None,
                },
            )]
            .into(),
        );
        let root = &snapshot.roots[0];
        let first = sync.join("Crème.pdf");
        let renamed = sync.join("Report.pdf");
        let indexed_name = || {
            let rows = db.prepare(c"SELECT name FROM file").unwrap();
            let name = rows.next().unwrap().then(|| rows.text(0));
            if name.is_some() {
                assert!(!rows.next().unwrap());
            }
            name
        };
        fs::write(&first, []).unwrap();
        index_root(&db, &snapshot, root, &|| false).unwrap();
        assert_eq!(indexed_name().as_deref(), Some("creme.pdf"));
        fs::rename(&first, &renamed).unwrap();
        index_root(&db, &snapshot, root, &|| false).unwrap();
        assert_eq!(indexed_name().as_deref(), Some("report.pdf"));
        fs::remove_file(renamed).unwrap();
        assert!(index_root(&db, &snapshot, root, &|| true).is_err());
        assert_eq!(indexed_name().as_deref(), Some("report.pdf"));
        index_root(&db, &snapshot, root, &|| false).unwrap();
        assert_eq!(indexed_name(), None);
    }

    #[test]
    fn disabling_a_nested_provider_removes_old_rows_even_when_the_parent_is_unavailable() {
        let folder = TestFolder::new();
        let db = folder.database();
        let parent = folder.0.join("sync");
        let nested = parent.join("Dropbox");
        let similar = parent.join("Dropbox Backup");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&similar).unwrap();
        let private = nested.join("excluded.pdf");
        let public = similar.join("visible.pdf");
        for path in [&private, &public] {
            fs::write(path, []).unwrap();
        }
        let mut roots = Vec::new();
        add_root(&mut roots, Provider::OneDrive, parent.clone());
        add_root(&mut roots, Provider::Dropbox, nested);
        let enabled = FolderPreference {
            enabled: true,
            folder: None,
        };
        let both = Snapshot::new(
            roots.clone(),
            [
                (Provider::OneDrive, enabled.clone()),
                (Provider::Dropbox, enabled.clone()),
            ]
            .into(),
        );
        let count = |path: &Path| {
            let row = db
                .prepare(c"SELECT count(*) FROM file WHERE path=?1")
                .unwrap();
            row.bind(1, path.to_str().unwrap()).unwrap();
            assert!(row.next().unwrap());
            row.text(0)
        };
        assert!(refresh_index(&db, &both, &|| false).unwrap().is_empty());
        assert_eq!(count(&private), "2");
        assert_eq!(count(&public), "1");

        let just_parent = Snapshot::new(roots, [(Provider::OneDrive, enabled)].into());
        let offline = folder.0.join("offline");
        fs::rename(&parent, &offline).unwrap();
        let unavailable = refresh_index(&db, &just_parent, &|| false).unwrap();
        assert!(unavailable.contains(&Provider::OneDrive));
        assert_eq!(count(&private), "0");
        assert_eq!(count(&public), "1");

        fs::rename(offline, parent).unwrap();
        assert!(
            refresh_index(&db, &just_parent, &|| false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(count(&private), "0");
        assert_eq!(count(&public), "1");
    }

    #[test]
    fn disabled_cloud_paths_are_excluded_case_insensitively() {
        let mut roots = Vec::new();
        add_root(
            &mut roots,
            Provider::OneDrive,
            PathBuf::from(r"C:\User\OneDrive"),
        );
        let disabled = Snapshot::new(roots.clone(), Preferences::new());
        assert!(!disabled.allows(Path::new(r"c:\user\ONEDRIVE\report.pdf")));
        assert!(disabled.allows(Path::new(r"C:\User\OneDriveCopy\report.pdf")));
        let enabled = Snapshot::new(
            roots,
            [(
                Provider::OneDrive,
                FolderPreference {
                    enabled: true,
                    folder: None,
                },
            )]
            .into(),
        );
        assert!(enabled.allows(Path::new(r"C:\User\OneDrive\report.pdf")));
    }
}
