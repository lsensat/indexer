#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

mod config;
mod folders;
mod hints;
mod launcher;
mod mail_apps;
#[cfg(target_os = "macos")]
mod native;
mod report;

#[cfg(target_os = "macos")]
fn main() {
    native::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Indexer for Mac runs on macOS. Run cargo test to verify its portable logic.");
}
