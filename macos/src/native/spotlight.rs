//! File name search through Spotlight, off the main thread.

use crate::launcher::{is_user_file, search_term};
use dispatch2::DispatchQueue;
use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Sender},
    thread,
};

/// More hits than this are not worth ranking.
const LIMIT: usize = 400;

pub struct Spotlight {
    requests: Sender<(u64, String, u16)>,
}

impl Spotlight {
    /// `deliver` runs on the main thread with the files found for a request.
    pub fn start(deliver: fn(u64, Vec<PathBuf>)) -> Self {
        let (requests, queue) = mpsc::channel::<(u64, String, u16)>();
        thread::spawn(move || {
            let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
                return;
            };
            while let Ok(mut request) = queue.recv() {
                // Only the newest of the queries typed meanwhile matters.
                while let Ok(newer) = queue.try_recv() {
                    request = newer;
                }
                let (generation, query, recent_days) = request;
                let recent = query.trim().is_empty();
                let arguments = if recent {
                    if recent_days == 0 {
                        continue;
                    }
                    let used = format!(
                        "(kMDItemLastUsedDate >= $time.today(-{recent_days}) || \
                         kMDItemFSContentChangeDate >= $time.today(-{recent_days})) && \
                         kMDItemContentType != 'public.folder'"
                    );
                    vec![used]
                } else {
                    let Some(term) = search_term(&query) else {
                        continue;
                    };
                    vec!["-name".to_owned(), term]
                };
                let Ok(mut child) = Command::new("/usr/bin/mdfind")
                    .arg("-onlyin")
                    .arg(&home)
                    .args(arguments)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                else {
                    continue;
                };
                let mut files: Vec<_> = child
                    .stdout
                    .take()
                    .into_iter()
                    .flat_map(|output| BufReader::new(output).lines().map_while(Result::ok))
                    .map(PathBuf::from)
                    .filter(|path| is_user_file(path, &home))
                    // Recent files are sorted afterwards, so more of them are needed.
                    .take(if recent { LIMIT * 10 } else { LIMIT })
                    .collect();
                let _ = child.kill();
                let _ = child.wait();
                if recent {
                    files.sort_by_cached_key(|path| {
                        let changed = path.metadata().and_then(|data| data.modified()).ok();
                        std::cmp::Reverse(changed)
                    });
                }
                DispatchQueue::main().exec_async(move || deliver(generation, files));
            }
        });
        Self { requests }
    }

    /// An empty query asks for the files used in the last `recent_days`.
    pub fn search(&self, generation: u64, query: &str, recent_days: u16) {
        let _ = self
            .requests
            .send((generation, query.to_owned(), recent_days));
    }
}
