use std::fs;
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use tokio::io::DuplexStream;
use tokio::time::Instant;
use xdcc_daemon::config::{Config, Network};

use crate::fake_server::FakeServer;
use crate::network::{Log, accept_after, listen, refuse_nickname, register, start};
use crate::temp_dir;

/// A network with one channel and an account.
fn network(test: &str, password: &str) -> Network {
    let dir = temp_dir("login", test);
    let secret = dir.join("password");
    fs::write(&secret, password).unwrap();
    let config = dir.join("xdcc.toml");
    fs::write(
        &config,
        format!(
            "[networks.alpha]\nhost = \"irc.example\"\nnickname = \"finder\"\n\
             [networks.alpha.account]\nname = \"keeper\"\npassword_file = {secret:?}\n\
             [[networks.alpha.channels]]\nname = \"#one\"\n"
        ),
    )
    .unwrap();
    Config::load(&config).unwrap().networks.remove(0)
}

fn payload(password: &str) -> String {
    BASE64_STANDARD.encode(format!("\0keeper\0{password}"))
}

/// Answers the daemon until it waits for the reply to the `stage`th step of the login.
async fn step(server: &mut FakeServer<DuplexStream>, stage: usize, password: &str) {
    match stage {
        0 => {
            server.expect("CAP LS 302").await;
            register(server).await;
        }
        1 => {
            server
                .send(":irc.example CAP * LS :multi-prefix sasl=PLAIN")
                .await;
            server.expect("CAP REQ sasl").await;
        }
        2 => {
            server.send(":irc.example CAP finder ACK :sasl").await;
            server.expect("AUTHENTICATE PLAIN").await;
        }
        _ => {
            server.send("AUTHENTICATE +").await;
            server
                .expect(&format!("AUTHENTICATE {}", payload(password)))
                .await;
        }
    }
}

async fn negotiate(server: &mut FakeServer<DuplexStream>, last: usize) {
    for stage in 0..=last {
        step(server, stage, "hunter2").await;
    }
}

async fn succeed(server: &mut FakeServer<DuplexStream>) {
    server
        .send(":irc.example 900 finder finder!f@host.example keeper :Logged in")
        .await;
    server.send(":irc.example 903 finder :Successful").await;
    server.expect("CAP END").await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;
}

#[tokio::test(start_paused = true)]
async fn logs_in_with_sasl_before_joining() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut server, _stop, _task) = start(network("joins", "hunter2")).await;
    negotiate(&mut server, 2).await;

    server.send("AUTHENTICATE +").await;
    server.expect("AUTHENTICATE AGtlZXBlcgBodW50ZXIy").await;
    succeed(&mut server).await;

    assert!(log.0.lock().unwrap().contains("message=logged in"));
}

#[tokio::test(start_paused = true)]
async fn understands_every_way_to_offer_sasl() {
    let offers: [&[&str]; 4] = [
        &["CAP * LS * :multi-prefix sasl", "CAP * LS :away-notify"],
        &["CAP * LS * :multi-prefix", "CAP * LS :sasl=plain"],
        &["CAP * LS :sasl"],
        &["CAP * LS :sasl=EXTERNAL,PLAIN"],
    ];
    for (index, offer) in offers.into_iter().enumerate() {
        let network = network(&format!("offer{index}"), "hunter2");
        let (mut server, _stop, _task) = start(network).await;
        negotiate(&mut server, 0).await;

        for line in offer {
            server.send(format!(":irc.example {line}")).await;
        }
        server.expect("CAP REQ sasl").await;
        server.send(":irc.example CAP finder ACK :sasl ").await;
        server.expect("AUTHENTICATE PLAIN").await;
        step(&mut server, 3, "hunter2").await;
        // The list of mechanisms means nothing once the answer is sent.
        server
            .send(":irc.example 908 finder PLAIN :are available")
            .await;
        succeed(&mut server).await;
    }
}

#[tokio::test(start_paused = true)]
async fn never_sends_the_password_without_sasl_plain() {
    let cases = [
        (0, "CAP * LS :multi-prefix", "does not offer SASL\""),
        (0, "CAP * LS :sasl=EXTERNAL", "does not offer SASL PLAIN"),
        (0, "421 finder CAP :Unknown command", "421 CAP: Unknown"),
        (0, "410 finder LS :Invalid command", "410: Invalid command"),
        (0, "001 finder :Welcome", "welcomed before the login"),
        (0, "904 finder :Failed", "904: Failed"),
        (
            0,
            "908 finder EXTERNAL :are available",
            "908: are available",
        ),
        (0, "AUTHENTICATE +", "unexpected challenge"),
        (1, "CAP finder NAK :sasl", "did not grant"),
        (1, "CAP finder ACK :-sasl", "did not grant"),
        (1, "001 finder :Welcome", "welcomed before the login"),
        (2, "421 finder AUTHENTICATE :Unknown", "421 AUTHENTICATE"),
        (2, "AUTHENTICATE abcd", "unexpected challenge"),
        (
            2,
            "902 finder :Account locked",
            "login refused: 902: Account locked",
        ),
        (2, "904 finder :Failed", "904: Failed"),
        (
            2,
            "908 finder EXTERNAL :are available",
            "908: are available",
        ),
        (3, "001 finder :Welcome", "welcomed before the login"),
        (3, "901 finder :Logged out", "901: Logged out"),
        (
            3,
            "902 finder :Account locked",
            "login refused: 902: Account locked",
        ),
        (3, "904 finder :Failed", "login refused: 904: Failed"),
        (3, "905 finder :Too long", "905: Too long"),
        (3, "906 finder :Aborted", "906: Aborted"),
        (3, "907 finder :Already", "907: Already"),
    ];
    for (index, (stage, reply, reason)) in cases.into_iter().enumerate() {
        let log = Log::default();
        let _guard = tracing::subscriber::set_default(log.clone());
        let network = network(&format!("refusal{index}"), "hunter2");
        let (mut server, _stop, _task) = start(network).await;
        negotiate(&mut server, stage).await;

        server.send(format!(":irc.example {reply}")).await;
        server.expect_close().await;

        let log = log.0.lock().unwrap();
        let refused = reason.starts_with("login refused");
        assert_eq!(
            log.contains("SASL login failed: "),
            !refused,
            "{reply}: {log}"
        );
        assert!(log.contains(reason), "{reply}: {log}");
    }
}

#[tokio::test(start_paused = true)]
async fn splits_a_long_sasl_answer() {
    // With the account name, 294 bytes of password make exactly 400 of base64.
    for length in [291, 292, 500, 592] {
        let password = "x".repeat(length);
        let network = network(&format!("long{length}"), &password);
        let (mut server, _stop, _task) = start(network).await;
        negotiate(&mut server, 2).await;
        server.send("AUTHENTICATE +").await;

        let payload = payload(&password);
        let mut rest = payload.as_str();
        while !rest.is_empty() {
            let (chunk, tail) = rest.split_at(rest.len().min(400));
            server.expect(&format!("AUTHENTICATE {chunk}")).await;
            rest = tail;
        }
        if payload.len().is_multiple_of(400) {
            server.expect("AUTHENTICATE +").await;
        }
        succeed(&mut server).await;
    }
}

#[tokio::test(start_paused = true)]
async fn logs_in_to_the_account_with_a_fallback_nickname() {
    let (mut server, _stop, _task) = start(network("fallback", "hunter2")).await;
    negotiate(&mut server, 0).await;

    refuse_nickname(&mut server, "433").await;
    server.expect("NICK finder1").await;
    for stage in 1..=3 {
        step(&mut server, stage, "hunter2").await;
    }

    succeed(&mut server).await;
}

#[tokio::test(start_paused = true)]
async fn gives_up_on_a_sasl_login_without_answer() {
    for last in 0..=3 {
        let log = Log::default();
        let _guard = tracing::subscriber::set_default(log.clone());
        let network = network(&format!("silent{last}"), "hunter2");
        let (mut connections, _stop, _task) = listen(network, 1024);
        let mut server = connections.accept().await;
        let connected = Instant::now();

        for stage in 0..=last {
            step(&mut server, stage, "hunter2").await;
            tokio::time::advance(Duration::from_secs(10)).await;
        }
        server.expect_close().await;

        assert_eq!(connected.elapsed(), Duration::from_secs(60));
        assert!(log.0.lock().unwrap().contains("SASL login timed out"));
        accept_after(&mut connections, 10).await;
    }
}

#[tokio::test(start_paused = true)]
async fn logs_in_again_after_a_reconnect() {
    let (mut connections, _stop, _task) = listen(network("again", "hunter2"), 1024);
    let mut server = connections.accept().await;
    negotiate(&mut server, 3).await;
    succeed(&mut server).await;
    drop(server);

    let mut server = accept_after(&mut connections, 10).await;

    negotiate(&mut server, 3).await;
    succeed(&mut server).await;
}

#[tokio::test(start_paused = true)]
async fn never_logs_the_account_password() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let password = "hunter2-".repeat(50);
    let payload = payload(&password);
    let (first, second) = payload.split_at(400);
    let (mut server, _stop, _task) = start(network("echo", &password)).await;
    negotiate(&mut server, 2).await;
    server.send("AUTHENTICATE +").await;
    server.expect(&format!("AUTHENTICATE {first}")).await;
    server.expect(&format!("AUTHENTICATE {second}")).await;

    server
        .send(format!(
            ":irc.example 904 finder :{password} {payload} {first} {second}"
        ))
        .await;
    server.expect_close().await;

    let log = log.0.lock().unwrap();
    let redacted = "904: <redacted> <redacted> <redacted> <redacted>\"";
    assert!(log.contains(redacted), "{log}");
}

#[tokio::test(start_paused = true)]
async fn waits_ten_minutes_after_a_refused_login() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut connections, _stop, _task) = listen(network("refused", "hunter2"), 1024);
    let mut server = connections.accept().await;

    for _ in 0..2 {
        negotiate(&mut server, 3).await;
        server
            .send(":irc.example 904 finder :No hunter2 here")
            .await;
        server.expect_close().await;
        server = accept_after(&mut connections, 600).await;
    }
    // The refusals did not count towards the usual delay.
    drop(server);
    accept_after(&mut connections, 10).await;

    let log = log.0.lock().unwrap();
    let reason = r#"reason="login refused: 904: No <redacted> here""#;
    assert!(log.contains(reason), "{log}");
    assert!(log.contains("delay=600s"), "{log}");
    assert!(!log.contains("hunter2"), "{log}");
}

#[tokio::test(start_paused = true)]
async fn retries_other_login_failures_with_the_usual_delay() {
    let (mut connections, _stop, _task) = listen(network("retried", "hunter2"), 1024);
    let mut server = connections.accept().await;

    for seconds in [10, 20] {
        negotiate(&mut server, 3).await;
        server.send(":irc.example 905 finder :Too long").await;
        server.expect_close().await;
        server = accept_after(&mut connections, seconds).await;
    }
}
