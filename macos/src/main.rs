#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[path = "../../src/hint_labels.rs"]
mod hint_labels;

#[cfg(any(target_os = "macos", feature = "check-native", test))]
mod config;
#[cfg(any(target_os = "macos", feature = "check-native", test))]
mod hints;
#[cfg(any(target_os = "macos", feature = "check-native"))]
mod native;

#[cfg(target_os = "macos")]
fn main() {
    native::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Indexer for Mac runs on macOS. Run cargo test to verify its portable logic.");
}
