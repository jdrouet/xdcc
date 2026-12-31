use std::fmt::Write;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::DuplexStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::field::{Field, Visit};
use tracing::span;
use xdcc_daemon::config::{Config, Network};
use xdcc_daemon::network::stay_connected;

use crate::fake_server::FakeServer;

/// A network with these channels and keys, and maybe a password.
fn network(test: &str, password: Option<&str>, channels: &[(&str, Option<&str>)]) -> Network {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("network")
        .join(test);
    fs::create_dir_all(&dir).unwrap();
    let secret = |name: &str, value: &str| {
        let path = dir.join(name);
        fs::write(&path, value).unwrap();
        path
    };
    let mut config = "[networks.alpha]\nhost = \"irc.example\"\nnickname = \"finder\"\n".to_owned();
    if let Some(password) = password {
        let path = secret("password", password);
        writeln!(config, "password_file = {path:?}").unwrap();
    }
    for (index, (name, key)) in channels.iter().enumerate() {
        writeln!(config, "[[networks.alpha.channels]]\nname = {name:?}").unwrap();
        if let Some(key) = key {
            let path = secret(&format!("key{index}"), key);
            writeln!(config, "key_file = {path:?}").unwrap();
        }
    }
    let path = dir.join("xdcc.toml");
    fs::write(&path, config).unwrap();
    Config::load(&path).unwrap().networks.remove(0)
}

type Started = (
    FakeServer<DuplexStream>,
    watch::Sender<bool>,
    JoinHandle<()>,
);

fn start(network: Network) -> Started {
    start_with_buffer(network, 64 * 1024)
}

fn start_with_buffer(network: Network, buffer: usize) -> Started {
    let (client, server) = tokio::io::duplex(buffer);
    let client = Mutex::new(Some(client));
    let connect = move || std::future::ready(Ok(client.lock().unwrap().take().unwrap()));
    let (stop, stopped) = watch::channel(false);
    let task = tokio::spawn(stay_connected(network, connect, stopped));
    (FakeServer::new(server), stop, task)
}

async fn register(server: &mut FakeServer<DuplexStream>) {
    server.expect("NICK finder").await;
    server.expect("USER finder 0 * finder").await;
}

#[tokio::test(start_paused = true)]
async fn joins_every_channel() {
    let network = network("joins", None, &[("#one", None), ("#two", None)]);
    let (mut server, _stop, _task) = start(network);

    register(&mut server).await;
    server.welcome("finder").await;

    server.expect("JOIN #one").await;
    server.expect("JOIN #two").await;
}

#[tokio::test(start_paused = true)]
async fn sends_the_password_and_the_channel_key() {
    let network = network("secrets", Some("pass word"), &[("#one", Some("sesame"))]);
    let (mut server, _stop, _task) = start(network);

    server.expect("PASS :pass word").await;
    register(&mut server).await;
    server.welcome("finder").await;

    server.expect("JOIN #one sesame").await;
}

#[tokio::test(start_paused = true)]
async fn answers_ping_before_and_after_the_welcome() {
    let (mut server, _stop, _task) = start(network("ping", None, &[("#one", None)]));
    register(&mut server).await;

    server.send("PING :before").await;
    server.expect("PONG before").await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;
    server.send("PING :after all").await;
    server.expect("PONG :after all").await;
}

#[tokio::test(start_paused = true)]
async fn spaces_out_many_joins() {
    let names = ["#1", "#2", "#3", "#4", "#5", "#6", "#7"];
    let network = network("paced", None, &names.map(|name| (name, None)));
    let (mut server, _stop, _task) = start(network);
    register(&mut server).await;
    let welcomed = Instant::now();
    server.welcome("finder").await;

    for name in &names[..4] {
        server.expect(&format!("JOIN {name}")).await;
    }
    server.send("PING :queued").await;
    server.expect("PONG queued").await;
    assert_eq!(welcomed.elapsed(), Duration::ZERO);
    // A second welcome does not start over.
    server.welcome("finder").await;

    for (name, seconds) in names[4..].iter().zip([2, 4, 6]) {
        server.expect(&format!("JOIN {name}")).await;
        assert_eq!(welcomed.elapsed(), Duration::from_secs(seconds));
    }
}

#[tokio::test(start_paused = true)]
async fn survives_hostile_lines() {
    let (mut server, _stop, _task) = start(network("hostile", None, &[("#one", None)]));
    register(&mut server).await;

    server.send("").await;
    server.send(":").await;
    server.send(b"\xff\xfe\x00 garbage").await;
    server.send("x".repeat(20_000)).await;
    server.send("PING").await;
    server.send(format!("PING :{}", "x".repeat(600))).await;
    server.send("PING :a\rb").await;
    server.send("001").await;
    server.send("PING :still here").await;

    server.expect("JOIN #one").await;
    server.expect("PONG :still here").await;
}

#[tokio::test(start_paused = true)]
async fn quits_when_stopped() {
    let (mut server, stop, task) = start(network("quit", None, &[("#one", None)]));
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;
    let stopped = Instant::now();

    stop.send(true).unwrap();
    server.expect("QUIT").await;
    drop(server);
    task.await.unwrap();

    assert_eq!(stopped.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn stops_even_if_the_server_never_closes() {
    let (mut server, stop, task) = start(network("no-close", None, &[("#one", None)]));
    register(&mut server).await;
    let stopped = Instant::now();

    stop.send(true).unwrap();
    server.expect("QUIT").await;
    task.await.unwrap();

    assert_eq!(stopped.elapsed(), Duration::from_secs(2));
    server.expect_close().await;
}

#[tokio::test(start_paused = true)]
async fn finishes_the_line_being_written_before_quitting() {
    let network = network("partial", None, &[("#one", None)]);
    let (mut server, stop, task) = start_with_buffer(network, 8);
    // Lets the client fill the buffer and block halfway through NICK.
    tokio::task::yield_now().await;

    stop.send(true).unwrap();
    register(&mut server).await;
    server.expect("QUIT").await;
    drop(server);
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stops_while_connecting() {
    let (stop, stopped) = watch::channel(false);
    let connect = std::future::pending::<io::Result<DuplexStream>>;
    let network = network("connecting", None, &[("#one", None)]);
    let task = tokio::spawn(stay_connected(network, connect, stopped));
    tokio::task::yield_now().await;
    let dropped = Instant::now();

    drop(stop);
    task.await.unwrap();

    assert_eq!(dropped.elapsed(), Duration::ZERO);
}

/// Keeps every field of every event.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<String>>);

impl Visit for Log {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        writeln!(self.0.lock().unwrap(), "{field}={value:?}").unwrap();
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

#[tokio::test(start_paused = true)]
async fn ends_on_a_server_error_without_logging_secrets() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    // The key contains the password: neither may show, even in part.
    let network = network("error", Some("sesame"), &[("#one", Some("open-sesame"))]);
    let (mut server, _stop, task) = start(network);
    server.expect("PASS sesame").await;
    register(&mut server).await;

    server.send("ERROR :bad open-sesame or sesame\x1b").await;
    server.expect_close().await;
    task.await.unwrap();

    let log = log.0.lock().unwrap();
    assert!(
        log.contains(r#"reason="ERROR: bad <redacted> or <redacted>\u{1b}""#),
        "{log}"
    );
    assert!(!log.contains("sesame"), "{log}");
}
