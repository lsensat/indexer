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
    requests: Sender<(u64, String)>,
}

impl Spotlight {
    /// `deliver` runs on the main thread with the files found for a request.
    pub fn start(deliver: fn(u64, Vec<PathBuf>)) -> Self {
        let (requests, queue) = mpsc::channel::<(u64, String)>();
        thread::spawn(move || {
            let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
                return;
            };
            while let Ok(mut request) = queue.recv() {
                // Only the newest of the queries typed meanwhile matters.
                while let Ok(newer) = queue.try_recv() {
                    request = newer;
                }
                let (generation, query) = request;
                let Some(term) = search_term(&query) else {
                    continue;
                };
                let Ok(mut child) = Command::new("/usr/bin/mdfind")
                    .arg("-onlyin")
                    .arg(&home)
                    .arg("-name")
                    .arg(term)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                else {
                    continue;
                };
                let files: Vec<_> = child
                    .stdout
                    .take()
                    .into_iter()
                    .flat_map(|output| BufReader::new(output).lines().map_while(Result::ok))
                    .map(PathBuf::from)
                    .filter(|path| is_user_file(path, &home))
                    .take(LIMIT)
                    .collect();
                let _ = child.kill();
                let _ = child.wait();
                DispatchQueue::main().exec_async(move || deliver(generation, files));
            }
        });
        Self { requests }
    }

    pub fn search(&self, generation: u64, query: &str) {
        let _ = self.requests.send((generation, query.to_owned()));
    }
}
