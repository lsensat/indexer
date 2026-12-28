//! Sizes and times as the Information page words them.

use std::{path::Path, time::Duration};

pub fn size(bytes: u64) -> String {
    match bytes {
        0 => "—".into(),
        1..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

pub fn ago(elapsed: Duration) -> String {
    match elapsed.as_secs() {
        0..60 => "Just now".into(),
        seconds @ 60..3600 => format!("{} min ago", seconds / 60),
        seconds => format!("{} h ago", seconds / 3600),
    }
}

/// The bytes held by the files directly inside a folder.
pub fn folder_size(folder: &Path) -> u64 {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_ages_read_naturally() {
        assert_eq!(size(0), "—");
        assert_eq!(size(1), "1 KB");
        assert_eq!(size(2_500_000), "2.5 MB");
        assert_eq!(ago(Duration::from_secs(5)), "Just now");
        assert_eq!(ago(Duration::from_secs(600)), "10 min ago");
        assert_eq!(ago(Duration::from_secs(7300)), "2 h ago");
    }
}
