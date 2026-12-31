use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use tokio::net::{TcpListener, TcpStream};
use tokio::process::Child;
use tokio::time::timeout;

use crate::fake_server::{FakeServer, REAL_LIMIT, accept};
use crate::temp_dir;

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
    assert_eq!(
        output.stderr,
        b"usage: xdcc-daemon <config.toml> | --version\n"
    );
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

fn config_file(test: &str, content: &str) -> PathBuf {
    let dir = temp_dir("cli", test);
    let path = dir.join("xdcc.toml");
    fs::write(&path, content).unwrap();
    path
}

/// A plaintext network on a loopback port, with two channels.
async fn network(name: &str, network_keys: &str, channel_keys: &str) -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = format!(
        "[networks.{name}]\nhost = \"127.0.0.1\"\nport = {port}\ntls = false\n\
         nickname = \"finder\"\n{network_keys}\n\
         [[networks.{name}.channels]]\nname = \"#{name}-one\"\n{channel_keys}\n\
         [[networks.{name}.channels]]\nname = \"#{name}-two\"\n"
    );
    (listener, config)
}

/// A daemon that is killed if the test fails.
fn spawn(config: PathBuf, env: &[(&str, &str)]) -> Child {
    tokio::process::Command::new(env!("CARGO_BIN_EXE_xdcc-daemon"))
        .arg(config)
        .envs(env.iter().copied())
        .env_remove("XDCC_TEST_UNSET")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn exit(daemon: Child) -> Output {
    let output = timeout(REAL_LIMIT, daemon.wait_with_output()).await;
    output.expect("the daemon did not exit").unwrap()
}

fn kill(daemon: &Child, signal: &str) {
    let pid = daemon.id().unwrap().to_string();
    let status = Command::new("kill").args([signal, &pid]).status().unwrap();
    assert!(status.success());
}

async fn join(listener: &TcpListener, name: &str) -> FakeServer<TcpStream> {
    let mut server = FakeServer::real_time(accept(listener).await);
    server.expect("NICK finder").await;
    server.expect("USER finder 0 * finder").await;
    server.welcome("finder").await;
    server.expect(&format!("JOIN #{name}-one")).await;
    server.expect(&format!("JOIN #{name}-two")).await;
    server
}

/// Answers the daemon until it has sent its SASL payload.
async fn log_in(listener: &TcpListener, payload: &str) -> FakeServer<TcpStream> {
    let mut server = FakeServer::real_time(accept(listener).await);
    server.expect("CAP LS 302").await;
    server.expect("NICK finder").await;
    server.expect("USER finder 0 * finder").await;
    server.send(":irc.example CAP * LS :sasl").await;
    server.expect("CAP REQ sasl").await;
    server.send(":irc.example CAP finder ACK :sasl").await;
    server.expect("AUTHENTICATE PLAIN").await;
    server.send("AUTHENTICATE +").await;
    server.expect(&format!("AUTHENTICATE {payload}")).await;
    server
}

#[tokio::test]
async fn joins_two_networks() {
    let (alpha, alpha_config) = network("alpha", "", "").await;
    let (beta, beta_config) = network("beta", "", "").await;
    let config = config_file("two-networks", &(alpha_config + &beta_config));
    let _daemon = spawn(config, &[]);

    let _alpha = join(&alpha, "alpha").await;
    let _beta = join(&beta, "beta").await;
}

#[tokio::test]
async fn takes_secrets_from_the_environment() {
    let (listener, config) = network(
        "alpha",
        "password_env = \"XDCC_TEST_PASSWORD\"",
        "key_env = \"XDCC_TEST_KEY\"",
    )
    .await;
    let daemon = spawn(
        config_file("environment", &config),
        &[
            ("XDCC_TEST_PASSWORD", "hunter2"),
            ("XDCC_TEST_KEY", "sesame"),
        ],
    );
    let mut server = FakeServer::real_time(accept(&listener).await);

    server.expect("PASS hunter2").await;
    server.expect("NICK finder").await;
    server.expect("USER finder 0 * finder").await;
    server.welcome("finder").await;
    server.expect("JOIN #alpha-one sesame").await;
    server.expect("JOIN #alpha-two").await;
    server.send("ERROR :no hunter2, no sesame").await;
    server.expect_close().await;
    kill(&daemon, "-TERM");
    let output = exit(daemon).await;

    let shown = [output.stdout, output.stderr].concat();
    let shown = String::from_utf8(shown).unwrap();
    assert!(shown.contains("disconnected"), "{shown}");
    assert!(
        !shown.contains("hunter2") && !shown.contains("sesame"),
        "{shown}"
    );
}

async fn assert_configuration_error(test: &str, content: &str, expected: &str) {
    let output = exit(spawn(config_file(test, content), &[])).await;

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(String::from_utf8(output.stderr).unwrap(), expected);
}

#[tokio::test]
async fn names_an_unset_environment_variable() {
    let (_listener, config) = network("alpha", "password_env = \"XDCC_TEST_UNSET\"", "").await;

    assert_configuration_error(
        "unset",
        &config,
        "networks.alpha.password_env: environment variable is not set\n",
    )
    .await;
}

#[tokio::test]
async fn stops_on_an_invalid_configuration() {
    assert_configuration_error("invalid", "", "networks: no network configured\n").await;
}

async fn assert_quits_on(signal: &str, test: &str) {
    let (listener, config) = network("alpha", "", "").await;
    let daemon = spawn(config_file(test, &config), &[]);
    let mut server = join(&listener, "alpha").await;

    kill(&daemon, signal);
    server.expect("QUIT").await;
    drop(server);

    assert!(exit(daemon).await.status.success());
}

#[tokio::test]
async fn quits_on_sigterm() {
    assert_quits_on("-TERM", "sigterm").await;
}

#[tokio::test]
async fn quits_on_ctrl_c() {
    assert_quits_on("-INT", "ctrl-c").await;
}

#[tokio::test]
async fn keeps_a_network_when_another_is_down() {
    let (alpha, alpha_config) = network("alpha", "", "").await;
    // Nothing listens on the port of a dropped listener.
    let (beta, beta_config) = network("beta", "", "").await;
    drop(beta);
    let config = config_file("one-down", &(alpha_config + &beta_config));
    let _daemon = spawn(config, &[]);

    let mut server = join(&alpha, "alpha").await;

    server.send("PING :still there").await;
    server.expect("PONG :still there").await;
}

#[tokio::test]
async fn a_refused_login_does_not_affect_the_other_networks() {
    let account = |name: &str| {
        format!(
            "[networks.{name}.account]\nname = \"keeper\"\n\
             password_env = \"XDCC_TEST_PASSWORD\"\nallow_plaintext = true"
        )
    };
    let (alpha, alpha_config) = network("alpha", &account("alpha"), "").await;
    let (beta, beta_config) = network("beta", &account("beta"), "").await;
    let config = config_file("refused-login", &(alpha_config + &beta_config));
    let daemon = spawn(config, &[("XDCC_TEST_PASSWORD", "hunter2")]);
    // `\0keeper\0hunter2` in base64.
    let payload = "AGtlZXBlcgBodW50ZXIy";

    let mut refusing = log_in(&alpha, payload).await;
    refusing
        .send(format!(":irc.example 904 finder :No hunter2 in {payload}"))
        .await;
    refusing.expect_close().await;

    let mut server = log_in(&beta, payload).await;
    server.send(":irc.example 903 finder :Successful").await;
    server.expect("CAP END").await;
    server.welcome("finder").await;
    server.expect("JOIN #beta-one").await;
    server.expect("JOIN #beta-two").await;

    kill(&daemon, "-TERM");
    server.expect("QUIT").await;
    drop(server);
    let output = exit(daemon).await;

    let shown = [output.stdout, output.stderr].concat();
    let shown = String::from_utf8(shown).unwrap();
    assert!(shown.contains("login refused"), "{shown}");
    assert!(shown.contains("delay=600s"), "{shown}");
    assert!(
        !shown.contains("hunter2") && !shown.contains(payload),
        "{shown}"
    );
}
