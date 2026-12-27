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
    let cloud = std::fs::read_dir(home.join("Library/CloudStorage"))
        .into_iter()
        .flatten()
        .flatten();
    let mut folders = 0;
    for folder in cloud.filter(|entry| entry.path().is_dir()) {
        folders += 1;
        lines.push(format!(
            "Cloud folder {}: {}",
            folder.file_name().to_string_lossy(),
            spotlight_count(&folder.path())
        ));
    }
    if folders == 0 {
        lines.push("Cloud folders: none found".into());
    }
    lines.push(String::new());
    lines.push("Not available on macOS yet".into());
    lines.push("Gmail · Microsoft and Outlook mail · Slack · Teams".into());
    lines.join("\n")
}

/// `deliver` runs on the main thread with the finished report.
pub fn start(deliver: fn(String)) {
    thread::spawn(move || {
        let report = report();
        DispatchQueue::main().exec_async(move || deliver(report));
    });
}
