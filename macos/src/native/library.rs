//! Indexer's own indexes, searched off the main thread: chosen cloud folders and mail.

use super::mail;
use crate::{
    folders,
    launcher::{self, Item, Kind, Scope},
};
use dispatch2::DispatchQueue;
use indexer_core::{gmail, matching, net::escape};
use std::{
    path::PathBuf,
    sync::{
        Arc, RwLock,
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

const RESCAN: Duration = Duration::from_secs(900);
/// Enough for the launcher to choose from.
const CLOUD_HITS: usize = 50;

#[derive(Default)]
struct Cloud {
    files: Vec<PathBuf>,
    /// One line per chosen folder, for the Settings window.
    summary: Vec<String>,
}

pub struct Found {
    pub generation: u64,
    pub cloud: Vec<PathBuf>,
    pub mail: Vec<Item>,
}

pub struct Library {
    folders: Sender<Vec<PathBuf>>,
    searches: Sender<(u64, String)>,
    cloud: Arc<RwLock<Cloud>>,
}

impl Library {
    /// `deliver` runs on the main thread with the answer to a search.
    pub fn start(deliver: fn(Found)) -> Self {
        let cloud = Arc::new(RwLock::new(Cloud::default()));
        let (folders, chosen) = mpsc::channel::<Vec<PathBuf>>();
        let index = cloud.clone();
        thread::spawn(move || {
            let mut roots = Vec::new();
            loop {
                match chosen.recv_timeout(RESCAN) {
                    Ok(next) => roots = next,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                let mut next = Cloud::default();
                for root in &roots {
                    let files = folders::crawl(root, folders::LIMIT, || false);
                    let more = if files.len() >= folders::LIMIT {
                        " (limit reached)"
                    } else {
                        ""
                    };
                    next.summary.push(format!(
                        "{}: {} items indexed{more}",
                        folders::label(root),
                        files.len()
                    ));
                    next.files.extend(files);
                }
                if let Ok(mut index) = index.write() {
                    *index = next;
                }
            }
        });
        let (searches, queries) = mpsc::channel::<(u64, String)>();
        let index = cloud.clone();
        thread::spawn(move || {
            while let Ok(mut request) = queries.recv() {
                while let Ok(newer) = queries.try_recv() {
                    request = newer;
                }
                let (generation, query) = request;
                let found = search(generation, &query, &index);
                DispatchQueue::main().exec_async(move || deliver(found));
            }
        });
        Self {
            folders,
            searches,
            cloud,
        }
    }

    pub fn set_folders(&self, roots: &[String]) {
        let _ = self.folders.send(roots.iter().map(PathBuf::from).collect());
    }

    pub fn search(&self, generation: u64, query: &str) {
        let _ = self.searches.send((generation, query.to_owned()));
    }

    pub fn summary(&self) -> Vec<String> {
        self.cloud
            .read()
            .map(|cloud| cloud.summary.clone())
            .unwrap_or_default()
    }
}

fn search(generation: u64, query: &str, cloud: &RwLock<Cloud>) -> Found {
    let (scope, words) = launcher::scoped(query);
    let mut found = Found {
        generation,
        cloud: Vec::new(),
        mail: Vec::new(),
    };
    match scope {
        Scope::Mail => found.mail = messages(words),
        Scope::All | Scope::Files if !words.is_empty() => {
            let Ok(cloud) = cloud.read() else {
                return found;
            };
            let mut matched: Vec<_> = cloud
                .files
                .iter()
                .filter_map(|path| {
                    let name = path.file_name()?.to_str()?;
                    Some((matching::score(words, name, false)?, path))
                })
                .collect();
            matched.sort();
            found.cloud = matched
                .into_iter()
                .take(CLOUD_HITS)
                .map(|(_, path)| path.clone())
                .collect();
        }
        _ => {}
    }
    found
}

fn note(title: &str, subtitle: &str) -> Vec<Item> {
    vec![Item {
        kind: Kind::Mail,
        title: title.into(),
        subtitle: subtitle.into(),
        target: String::new(),
    }]
}

fn messages(words: &str) -> Vec<Item> {
    let Some(email) = mail::connected_email() else {
        return note("Gmail is not connected", "Settings → Email → Sign in");
    };
    let hits = mail::database(false)
        .and_then(|db| gmail::search(&db, &email, words, launcher::MAX_RESULTS));
    match hits {
        Ok(hits) if hits.is_empty() => note("No messages found", &email),
        Ok(hits) => hits
            .into_iter()
            .map(|hit| Item {
                kind: Kind::Mail,
                title: if hit.subject.is_empty() {
                    "(no subject)".into()
                } else {
                    hit.subject
                },
                subtitle: format!("{} · {}", hit.sender, hit.date),
                target: format!(
                    "https://mail.google.com/mail/?authuser={}#all/{}",
                    escape(&email),
                    escape(&hit.thread)
                ),
            })
            .collect(),
        Err(_) => note("Mail is not indexed yet", "Wait for the first sync"),
    }
}
