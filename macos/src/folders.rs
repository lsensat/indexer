//! The cloud folders synced to this Mac. Spotlight does not index streamed files, so
//! Indexer reads their names itself.

use std::path::{Path, PathBuf};

/// Names kept per folder, to bound memory.
pub const LIMIT: usize = 200_000;

/// The cloud folders a person can choose to search.
pub fn cloud_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<_> = std::fs::read_dir(home.join("Library/CloudStorage"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
    if icloud.is_dir() {
        roots.push(icloud);
    }
    roots.sort();
    roots
}

pub fn label(root: &Path) -> String {
    match root.file_name().and_then(|name| name.to_str()) {
        Some("com~apple~CloudDocs") => "iCloud Drive".into(),
        Some(name) => name.into(),
        None => root.to_string_lossy().into_owned(),
    }
}

/// Every visible file and folder below `root`. Links are not followed.
pub fn crawl(root: &Path, limit: usize, cancelled: impl Fn() -> bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(folder) = pending.pop() {
        if cancelled() {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if found.len() >= limit {
                return found;
            }
            if kind.is_dir() && path.extension().is_none_or(|extension| extension != "app") {
                pending.push(path.clone());
            }
            if !kind.is_symlink() {
                found.push(path);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crawling_lists_visible_files_at_any_depth_up_to_the_limit() {
        let root = std::env::temp_dir().join(format!("indexer-cloud-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        for file in ["a/b/report.txt", ".hidden/secret.txt"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let mut names: Vec<_> = crawl(&root, LIMIT, || false)
            .iter()
            .map(|path| path.strip_prefix(&root).unwrap().to_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                Path::new("a"),
                Path::new("a/b"),
                Path::new("a/b/report.txt")
            ]
        );
        assert_eq!(crawl(&root, 1, || false).len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
