//! How much is searchable, for the Information page. Counting runs off the main thread.

use crate::launcher;
use dispatch2::DispatchQueue;
use std::{
    path::{Path, PathBuf},
    process::Command,
    thread,
};

fn spotlight_count(folder: &Path) -> String {
    Command::new("/usr/bin/mdfind")
        .arg("-onlyin")
        .arg(folder)
        .arg("-count")
        .arg("kMDItemContentType != 'public.folder'")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<u64>()
                .ok()
        })
        .map_or_else(|| "unavailable".into(), |count| count.to_string())
}

fn report() -> String {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let apps = launcher::scan_apps(&launcher::application_roots(&home)).len();
    let mut lines = vec![
        "Searchable now".to_owned(),
        format!("Applications: {apps}"),
        format!(
            "Files in your home folder (Spotlight): {}",
            spotlight_count(&home)
        ),
    ];
    lines.push(String::new());
    lines.push("Cloud folders and mail have their own tabs.".into());
    lines.join("\n")
}

/// `deliver` runs on the main thread with the finished report.
pub fn start(deliver: fn(String)) {
    thread::spawn(move || {
        let report = report();
        DispatchQueue::main().exec_async(move || deliver(report));
    });
}
