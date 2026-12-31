use std::fs;
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use tokio::io::DuplexStream;
use tokio::time::Instant;
use xdcc_daemon::config::{Config, Network};

use crate::fake_server::FakeServer;
use crate::network::{Log, accept_after, listen, pass, refuse_nickname, register, start, sync};
use crate::temp_dir;

const PREFIX: &str = "NickServ!NickServ@services.host";

/// A network with one channel and an account.
fn network(test: &str, password: &str) -> Network {
    load(test, password, "")
}

/// The same, on a network where NickServ logs in.
fn nickserv_network(test: &str) -> Network {
    let nickserv = format!(
        "[networks.alpha.account.nickserv]\n\
         address = \"NickServ@services.host\"\nprefix = \"{PREFIX}\"\n"
    );
    load(test, "hunter2", &nickserv)
}

fn load(test: &str, password: &str, nickserv: &str) -> Network {
    let dir = temp_dir("login", test);
    let secret = dir.join("password");
    fs::write(&secret, password).unwrap();
    let config = dir.join("xdcc.toml");
    fs::write(
        &config,
        format!(
            "[networks.alpha]\nhost = \"irc.example\"\nnickname = \"finder\"\n\
             [networks.alpha.account]\nname = \"keeper\"\npassword_file = {secret:?}\n{nickserv}\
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

/// Registers without `CAP`, is welcomed and sends its password to NickServ.
async fn identify(server: &mut FakeServer<DuplexStream>, nickname: &str) {
    server.welcome(nickname).await;
    server
        .expect("PRIVMSG NickServ@services.host :IDENTIFY keeper hunter2")
        .await;
}

async fn notice(server: &mut FakeServer<DuplexStream>, prefix: &str, text: &str) {
    server
        .send(format!(":{prefix} NOTICE finder :{text}"))
        .await;
}

#[tokio::test(start_paused = true)]
async fn identifies_with_nickserv_before_joining() {
    let confirmations = [
        ":irc.example 900 finder finder!f@host.example keeper :Logged in".to_owned(),
        format!(":{PREFIX} NOTICE finder :You are now identified for \x02keeper\x02."),
        format!(":{PREFIX} NOTICE finder :Password accepted - you are now recognized."),
        format!(":{PREFIX} PRIVMSG finder :You are now \x02LOGGED IN\x02 as keeper."),
    ];
    for (index, confirmation) in confirmations.into_iter().enumerate() {
        let network = nickserv_network(&format!("confirmed{index}"));
        let (mut server, _stop, _task) = start(network).await;
        register(&mut server).await;
        identify(&mut server, "finder").await;
        // A second welcome neither identifies again nor joins.
        server.welcome("finder").await;
        pass(&mut server, 20).await;

        server.send(confirmation).await;
        server.expect("JOIN #one").await;
    }
}

#[tokio::test(start_paused = true)]
async fn joins_after_a_greeting_for_an_unregistered_nickname() {
    let (mut server, _stop, _task) = start(nickserv_network("greeted")).await;
    register(&mut server).await;
    identify(&mut server, "finder").await;

    let greeting = "Your nickname is not registered. To register it, use: \
                    /msg NickServ REGISTER password email";
    notice(&mut server, PREFIX, greeting).await;
    sync(&mut server).await;

    notice(&mut server, PREFIX, "You are now identified for keeper.").await;
    server.expect("JOIN #one").await;
}

#[tokio::test(start_paused = true)]
async fn ignores_a_confirmation_from_someone_else() {
    let (mut server, _stop, _task) = start(nickserv_network("impostor")).await;
    register(&mut server).await;
    let confirmation = "You are now identified for keeper.";
    // Too early: nothing was asked yet.
    notice(&mut server, PREFIX, confirmation).await;
    server
        .send(":irc.example 900 finder * keeper :Logged in")
        .await;
    identify(&mut server, "finder").await;

    for prefix in [
        "NickServ!someone@services.host",
        "NickServ!NickServ@elsewhere.example",
        "nickserv!NickServ@services.host",
        "ChanServ!NickServ@services.host",
        "irc.example",
    ] {
        notice(&mut server, prefix, confirmation).await;
        // Nor can they refuse the login.
        notice(&mut server, prefix, "Invalid password").await;
    }
    server.send(":irc.example MODE finder +r").await;
    sync(&mut server).await;

    notice(&mut server, PREFIX, confirmation).await;
    server.expect("JOIN #one").await;
}

#[tokio::test(start_paused = true)]
async fn waits_ten_minutes_when_nickserv_refuses() {
    let replies = [
        ("Invalid password for \x02keeper\x02.", 0),
        ("Password incorrect.", 0),
        ("Incorrect password", 0),
        ("Authentication failed.", 0),
        ("\x02keeper\x02 isn't registered.", 30),
        ("Your nick is not registered.", 30),
        ("keeper is not a registered nickname.", 30),
        ("Nope.", 30),
    ];
    for (index, (reply, seconds)) in replies.into_iter().enumerate() {
        let log = Log::default();
        let _guard = tracing::subscriber::set_default(log.clone());
        let network = nickserv_network(&format!("denied{index}"));
        let (mut connections, _stop, _task) = listen(network, 1024);
        let mut server = connections.accept().await;
        register(&mut server).await;
        identify(&mut server, "finder").await;
        let asked = Instant::now();

        notice(&mut server, PREFIX, reply).await;
        server.expect_close().await;
        assert_eq!(asked.elapsed(), Duration::from_secs(seconds), "{reply}");
        accept_after(&mut connections, 600).await;

        let log = log.0.lock().unwrap();
        assert!(log.contains("login refused: NickServ"), "{reply}: {log}");
    }
}

#[tokio::test(start_paused = true)]
async fn retries_when_nickserv_is_away() {
    for target in ["NickServ", "nickserv@services.host"] {
        let network = nickserv_network(&format!("missing-{target}"));
        let (mut connections, _stop, _task) = listen(network, 1024);
        let mut server = connections.accept().await;
        register(&mut server).await;
        identify(&mut server, "finder").await;
        let asked = Instant::now();

        server
            .send(format!(":irc.example 401 finder {target} :No such nick"))
            .await;
        server.expect_close().await;
        assert_eq!(asked.elapsed(), Duration::ZERO);
        accept_after(&mut connections, 10).await;
    }

    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut connections, _stop, _task) = listen(nickserv_network("silent-service"), 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    identify(&mut server, "finder").await;
    let asked = Instant::now();

    pass(&mut server, 29).await;
    server.expect_close().await;
    assert_eq!(asked.elapsed(), Duration::from_secs(30));
    accept_after(&mut connections, 10).await;
    let log = log.0.lock().unwrap();
    assert!(log.contains("NickServ did not answer"), "{log}");
}

#[tokio::test(start_paused = true)]
async fn identifies_the_account_with_a_fallback_nickname() {
    let (mut server, _stop, _task) = start(nickserv_network("other-nickname")).await;
    register(&mut server).await;
    refuse_nickname(&mut server, "433").await;
    server.expect("NICK finder1").await;

    identify(&mut server, "finder1").await;
}

#[tokio::test(start_paused = true)]
async fn identifies_again_after_a_reconnect() {
    let (mut connections, _stop, _task) = listen(nickserv_network("identified-again"), 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    identify(&mut server, "finder").await;
    notice(&mut server, PREFIX, "Password accepted").await;
    server.expect("JOIN #one").await;
    drop(server);

    let mut server = accept_after(&mut connections, 10).await;

    register(&mut server).await;
    identify(&mut server, "finder").await;
}

#[tokio::test(start_paused = true)]
async fn never_logs_the_password_nickserv_repeats() {
    for reply in ["Invalid password: hunter2", "What is \x02hunter2\x02?"] {
        let log = Log::default();
        let _guard = tracing::subscriber::set_default(log.clone());
        let (mut server, _stop, _task) = start(nickserv_network("repeated")).await;
        register(&mut server).await;
        identify(&mut server, "finder").await;

        notice(&mut server, PREFIX, reply).await;
        server.expect_close().await;

        let log = log.0.lock().unwrap();
        assert!(log.contains("<redacted>"), "{log}");
        assert!(!log.contains("hunter2"), "{log}");
    }
}
