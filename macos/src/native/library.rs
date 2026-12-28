//! Indexer's own indexes, searched off the main thread: chosen cloud folders and mail.

use super::{chat, mail::Provider};
use crate::mail_apps;
use crate::{
    folders,
    launcher::{self, Item, Kind, Scope},
};
use dispatch2::DispatchQueue;
use indexer_core::{
    chat::{Kind as Service, valid_link},
    gmail::Hit,
    matching, microsoft,
    net::escape,
};
use std::{
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const RESCAN: Duration = Duration::from_secs(900);
/// Enough for the launcher to choose from.
const CLOUD_HITS: usize = 50;

#[derive(Default)]
struct Cloud {
    files: Vec<PathBuf>,
    /// One line per chosen folder, for the Settings window.
    summary: Vec<String>,
    scanned: Option<Instant>,
}

pub struct Found {
    pub generation: u64,
    pub cloud: Vec<PathBuf>,
    pub mail: Vec<Item>,
}

pub struct Library {
    /// New folders to read, or nothing to read the same ones again.
    folders: Sender<Option<Vec<PathBuf>>>,
    apple_mail: Arc<AtomicBool>,
    searches: Sender<(u64, String)>,
    cloud: Arc<RwLock<Cloud>>,
}

impl Library {
    /// `deliver` runs on the main thread with the answer to a search, and `scanned`
    /// after the folders have been read.
    pub fn start(deliver: fn(Found), scanned: fn()) -> Self {
        let cloud = Arc::new(RwLock::new(Cloud::default()));
        let (folders, chosen) = mpsc::channel::<Option<Vec<PathBuf>>>();
        let index = cloud.clone();
        thread::spawn(move || {
            let mut roots = Vec::new();
            loop {
                match chosen.recv_timeout(RESCAN) {
                    Ok(Some(next)) => roots = next,
                    Ok(None) | Err(RecvTimeoutError::Timeout) => {}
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
                next.scanned = (!roots.is_empty()).then(Instant::now);
                if let Ok(mut index) = index.write() {
                    *index = next;
                }
                DispatchQueue::main().exec_async(scanned);
            }
        });
        let (searches, queries) = mpsc::channel::<(u64, String)>();
        let index = cloud.clone();
        let apple_mail = Arc::new(AtomicBool::new(false));
        let exact = apple_mail.clone();
        thread::spawn(move || {
            while let Ok(mut request) = queries.recv() {
                while let Ok(newer) = queries.try_recv() {
                    request = newer;
                }
                let (generation, query) = request;
                let found = search(generation, &query, &index, exact.load(Ordering::Relaxed));
                DispatchQueue::main().exec_async(move || deliver(found));
            }
        });
        Self {
            folders,
            searches,
            cloud,
            apple_mail,
        }
    }

    pub fn set_folders(&self, roots: &[String]) {
        let _ = self
            .folders
            .send(Some(roots.iter().map(PathBuf::from).collect()));
    }

    pub fn rescan(&self) {
        let _ = self.folders.send(None);
    }

    pub fn set_mail_app(&self, path: &str) {
        self.apple_mail
            .store(mail_apps::is_apple_mail(path), Ordering::Relaxed);
    }

    /// The number of cloud items held, and how long ago they were read.
    pub fn stats(&self) -> (usize, Option<Duration>) {
        self.cloud.read().map_or((0, None), |cloud| {
            (cloud.files.len(), cloud.scanned.map(|at| at.elapsed()))
        })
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

fn search(generation: u64, query: &str, cloud: &RwLock<Cloud>, apple_mail: bool) -> Found {
    let (scope, words) = launcher::scoped(query);
    let mut found = Found {
        generation,
        cloud: Vec::new(),
        mail: Vec::new(),
    };
    match scope {
        Scope::Mail => found.mail = messages(words, apple_mail),
        Scope::Slack => found.mail = chats(&[Service::Slack], words),
        Scope::Teams => found.mail = chats(&[Service::Teams], words),
        Scope::Chat => found.mail = chats(&Service::ALL, words),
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

/// The web address that opens a message with its provider.
fn web_link(provider: Provider, email: &str, hit: &Hit) -> String {
    match provider {
        Provider::Gmail => format!(
            "https://mail.google.com/mail/?authuser={}#all/{}",
            escape(email),
            escape(&hit.thread)
        ),
        Provider::Microsoft if microsoft::outlook_url(&hit.link) => hit.link.clone(),
        Provider::Microsoft => "https://outlook.office.com/mail/".into(),
    }
}

/// The newest matches across every connected account.
fn messages(words: &str, apple_mail: bool) -> Vec<Item> {
    let accounts: Vec<_> = Provider::ALL
        .into_iter()
        .filter_map(|provider| Some((provider, provider.account()?)))
        .collect();
    if accounts.is_empty() {
        return note("No mail account is connected", "Settings → Email → Sign in");
    }
    let mut found = Vec::new();
    let mut indexed = false;
    for (provider, (key, email)) in &accounts {
        let Ok(hits) = provider.search(key, words, launcher::MAX_RESULTS) else {
            continue;
        };
        indexed = true;
        found.extend(hits.into_iter().map(|hit| (*provider, email, hit)));
    }
    if !indexed {
        return note("Mail is not indexed yet", "Wait for the first sync");
    }
    if found.is_empty() {
        return note("No messages found", "");
    }
    found.sort_by(|a, b| b.2.received.total_cmp(&a.2.received));
    found
        .into_iter()
        .take(launcher::MAX_RESULTS)
        .map(|(provider, email, hit)| {
            let target = apple_mail
                .then(|| mail_apps::apple_mail_url(&hit.internet_id))
                .flatten()
                .unwrap_or_else(|| web_link(provider, email, &hit));
            let mut subtitle = format!("{} · {}", hit.sender, hit.date);
            if accounts.len() > 1 {
                subtitle = format!("{subtitle} · {}", provider.label());
            }
            Item {
                kind: Kind::Mail,
                title: if hit.subject.is_empty() {
                    "(no subject)".into()
                } else {
                    hit.subject
                },
                subtitle,
                target,
            }
        })
        .collect()
}

/// The newest Slack and Teams matches among the connected services.
fn chats(services: &[Service], words: &str) -> Vec<Item> {
    let chat_note = |title: &str, subtitle: &str| {
        vec![Item {
            kind: Kind::Chat,
            title: title.into(),
            subtitle: subtitle.into(),
            target: String::new(),
        }]
    };
    let connected: Vec<_> = services
        .iter()
        .filter(|&&service| chat::account_label(service).is_some())
        .collect();
    if connected.is_empty() {
        return chat_note("Not connected", "Settings → Messaging → Connect");
    }
    if words.is_empty() {
        return chat_note("Type words to search messages", "");
    }
    let mut found = Vec::new();
    let mut indexed = false;
    for &&service in &connected {
        let hits = chat::database(service, false)
            .and_then(|db| indexer_core::chat::search(&db, words, launcher::MAX_RESULTS));
        let Ok(hits) = hits else { continue };
        indexed = true;
        found.extend(hits.into_iter().map(|hit| (service, hit)));
    }
    if !indexed {
        return chat_note("Messages are not indexed yet", "Wait for the first sync");
    }
    if found.is_empty() {
        return chat_note("No messages found", "");
    }
    found.sort_by_key(|(_, hit)| std::cmp::Reverse(hit.sent));
    found
        .into_iter()
        .take(launcher::MAX_RESULTS)
        .map(|(service, hit)| Item {
            kind: Kind::Chat,
            title: hit
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(160)
                .collect(),
            subtitle: format!("{} · {} · {}", hit.sender, hit.location, service.label()),
            // Only links to the provider's own message pages are opened.
            target: if valid_link(service, &hit.link) {
                hit.link
            } else {
                String::new()
            },
        })
        .collect()
}
