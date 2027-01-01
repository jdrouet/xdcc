mod announcement;
mod cli;
mod config;
mod download;
mod fake_bot;
mod fake_server;
mod index;
mod irc;
mod login;
mod network;
mod offer;
mod request;
mod search;
mod tls;
mod transfer;
mod web;

/// A directory of its own for each test.
fn temp_dir(group: &str, test: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(group)
        .join(test);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
