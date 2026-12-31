use std::process::{Command, Output};

fn daemon(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xdcc-daemon"))
        .args(args)
        .output()
        .unwrap()
}

fn assert_usage(args: &[&str]) {
    let output = daemon(args);

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, b"usage: xdcc-daemon --version\n");
}

#[test]
fn prints_name_and_version() {
    let output = daemon(&["--version"]);

    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        concat!("xdcc-daemon ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn rejects_an_argument_after_version() {
    assert_usage(&["--version", "extra"]);
}

#[test]
fn prints_usage_without_argument() {
    assert_usage(&[]);
}

#[test]
fn prints_usage_for_an_unknown_option() {
    assert_usage(&["--nope"]);
}
