use std::fmt::Write;
use std::fs;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use tokio::io::DuplexStream;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use tracing::field::{Field, Visit};
use tracing::span;
use xdcc_daemon::config::{Config, Network};
use xdcc_daemon::index::Pack;
use xdcc_daemon::network::stay_connected;
use xdcc_daemon::request::{self, Requester};

use crate::fake_server::FakeServer;
use crate::temp_dir;

/// A network with these channels and keys, and maybe a password.
fn network(test: &str, password: Option<&str>, channels: &[(&str, Option<&str>)]) -> Network {
    let dir = temp_dir("network", test);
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

pub(crate) type Started = (
    FakeServer<DuplexStream>,
    watch::Sender<bool>,
    JoinHandle<()>,
);

/// The server side of each connection the daemon makes.
pub(crate) struct Connections {
    streams: mpsc::UnboundedReceiver<DuplexStream>,
    /// What the daemon queued for the index.
    packs: mpsc::Receiver<Pack>,
    pub(crate) requester: Arc<Requester>,
}

impl Connections {
    pub(crate) async fn accept(&mut self) -> FakeServer<DuplexStream> {
        let connection = timeout(Duration::from_secs(2 * 60 * 60), self.streams.recv()).await;
        FakeServer::new(connection.expect("no connection").unwrap())
    }
}

pub(crate) fn listen(
    network: Network,
    buffer: usize,
) -> (Connections, watch::Sender<bool>, JoinHandle<()>) {
    listen_with_queue(network, buffer, 64)
}

/// Like `listen`, with room for `queue` packs.
fn listen_with_queue(
    network: Network,
    buffer: usize,
    queue: usize,
) -> (Connections, watch::Sender<bool>, JoinHandle<()>) {
    let (packs, queued) = mpsc::channel(queue);
    let (connections, accepted) = mpsc::unbounded_channel();
    let connect = move || {
        let (client, server) = tokio::io::duplex(buffer);
        // A test that no longer accepts leaves the client with a closed connection.
        let _ = connections.send(server);
        std::future::ready(Ok(client))
    };
    let (stop, stopped) = watch::channel(false);
    let (requester, requests) = request::channel();
    let task = tokio::spawn(stay_connected(network, packs, requests, connect, stopped));
    let connections = Connections {
        requester: Arc::new(requester),
        streams: accepted,
        packs: queued,
    };
    (connections, stop, task)
}

pub(crate) async fn start(network: Network) -> Started {
    start_with_buffer(network, 64 * 1024).await
}

async fn start_with_buffer(network: Network, buffer: usize) -> Started {
    let (mut connections, stop, task) = listen(network, buffer);
    (connections.accept().await, stop, task)
}

pub(crate) async fn register(server: &mut FakeServer<DuplexStream>) {
    server.expect("NICK finder").await;
    server.expect("USER finder 0 * finder").await;
}

#[tokio::test(start_paused = true)]
async fn joins_every_channel() {
    let network = network("joins", None, &[("#one", None), ("#two", None)]);
    let (mut server, _stop, _task) = start(network).await;

    register(&mut server).await;
    server.welcome("finder").await;

    server.expect("JOIN #one").await;
    server.expect("JOIN #two").await;
}

#[tokio::test(start_paused = true)]
async fn sends_the_password_and_the_channel_key() {
    let network = network("secrets", Some("pass word"), &[("#one", Some("sesame"))]);
    let (mut server, _stop, _task) = start(network).await;

    server.expect("PASS :pass word").await;
    register(&mut server).await;
    server.welcome("finder").await;

    server.expect("JOIN #one sesame").await;
}

#[tokio::test(start_paused = true)]
async fn answers_ping_before_and_after_the_welcome() {
    let (mut server, _stop, _task) = start(network("ping", None, &[("#one", None)])).await;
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
    let (mut server, _stop, _task) = start(network).await;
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
    let (mut server, _stop, _task) = start(network("hostile", None, &[("#one", None)])).await;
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
    let (mut server, stop, task) = start(network("quit", None, &[("#one", None)])).await;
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
    let (mut server, stop, task) = start(network("no-close", None, &[("#one", None)])).await;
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
    let (mut server, stop, task) = start_with_buffer(network, 8).await;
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
    let (packs, _queued) = mpsc::channel(1);
    let (_, requests) = request::channel();
    let task = tokio::spawn(stay_connected(network, packs, requests, connect, stopped));
    tokio::task::yield_now().await;
    let dropped = Instant::now();

    drop(stop);
    task.await.unwrap();

    assert_eq!(dropped.elapsed(), Duration::ZERO);
}

/// Keeps every field of every event.
#[derive(Clone, Default)]
pub(crate) struct Log(pub(crate) Arc<Mutex<String>>);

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
    let (mut server, stop, task) = start(network).await;
    server.expect("PASS sesame").await;
    register(&mut server).await;

    server.send("ERROR :bad open-sesame or sesame\x1b").await;
    server.expect_close().await;
    stop.send(true).unwrap();
    task.await.unwrap();

    let log = log.0.lock().unwrap();
    assert!(
        log.contains(r#"reason="ERROR: bad <redacted> or <redacted>\u{1b}""#),
        "{log}"
    );
    assert!(!log.contains("sesame"), "{log}");
}

/// Registers on a connection and joins its only channel.
pub(crate) async fn join(server: &mut FakeServer<DuplexStream>) {
    register(server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;
    server.send(":finder!f@host.example JOIN #one").await;
}

/// Accepts the next connection and checks how long the daemon waited for it.
pub(crate) async fn accept_after(
    connections: &mut Connections,
    seconds: u64,
) -> FakeServer<DuplexStream> {
    let since = Instant::now();
    let server = connections.accept().await;
    assert_eq!(since.elapsed(), Duration::from_secs(seconds));
    server
}

pub(crate) fn one_channel(test: &str) -> Network {
    network(test, None, &[("#one", None)])
}

#[tokio::test(start_paused = true)]
async fn reconnects_and_rejoins() {
    let (mut connections, _stop, _task) = listen(one_channel("rejoin"), 1024);
    let mut server = connections.accept().await;
    join(&mut server).await;

    drop(server);
    let mut server = accept_after(&mut connections, 10).await;

    join(&mut server).await;
}

#[tokio::test(start_paused = true)]
async fn waits_longer_after_each_failure() {
    let (mut connections, _stop, _task) = listen(one_channel("longer"), 1024);
    drop(connections.accept().await);

    for seconds in [10, 20, 40, 80, 160, 320, 600, 600] {
        drop(accept_after(&mut connections, seconds).await);
    }
}

#[tokio::test(start_paused = true)]
async fn starts_over_after_a_stable_connection() {
    let (mut connections, _stop, _task) = listen(one_channel("stable"), 1024);
    drop(connections.accept().await);
    drop(accept_after(&mut connections, 10).await);
    let mut server = accept_after(&mut connections, 20).await;
    join(&mut server).await;
    let welcomed = Instant::now();

    for _ in 0..10 {
        server.expect("PING alive").await;
        server.send(":irc.example PONG irc.example alive").await;
    }
    assert_eq!(welcomed.elapsed(), Duration::from_secs(600));
    drop(server);

    accept_after(&mut connections, 10).await;
}

#[tokio::test(start_paused = true)]
async fn keeps_waiting_longer_when_dropped_after_the_welcome() {
    let (mut connections, _stop, _task) = listen(one_channel("welcomed"), 1024);
    let mut server = connections.accept().await;

    for seconds in [10, 20, 40] {
        join(&mut server).await;
        drop(server);
        server = accept_after(&mut connections, seconds).await;
    }
}

#[tokio::test(start_paused = true)]
async fn pings_a_silent_server_then_reconnects() {
    let (mut connections, _stop, _task) = listen(one_channel("silent"), 1024);
    let mut server = connections.accept().await;
    join(&mut server).await;
    let mut heard = Instant::now();

    // Any line shows that the server is alive.
    server.expect("PING alive").await;
    assert_eq!(heard.elapsed(), Duration::from_secs(60));
    server.send(":irc.example NOTICE finder :busy").await;
    heard = Instant::now();
    server.expect("PING alive").await;
    assert_eq!(heard.elapsed(), Duration::from_secs(60));
    server.expect_close().await;
    assert_eq!(heard.elapsed(), Duration::from_secs(90));

    accept_after(&mut connections, 10).await;
}

#[tokio::test(start_paused = true)]
async fn gives_up_on_a_connection_that_never_answers() {
    // Connected, but never welcomed.
    let (mut connections, _stop, _task) = listen(one_channel("mute"), 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    let connected = Instant::now();
    server.expect_close().await;
    assert_eq!(connected.elapsed(), Duration::from_secs(60));
    accept_after(&mut connections, 10).await;

    // Never connected.
    let (attempts, mut attempted) = mpsc::unbounded_channel();
    let connect = move || {
        attempts.send(Instant::now()).unwrap();
        std::future::pending::<io::Result<DuplexStream>>()
    };
    let (_stop, stopped) = watch::channel(false);
    let (packs, _queued) = mpsc::channel(1);
    let network = one_channel("pending");
    let (_, requests) = request::channel();
    let _task = tokio::spawn(stay_connected(network, packs, requests, connect, stopped));
    let first = attempted.recv().await.unwrap();
    let second = attempted.recv().await.unwrap();
    assert_eq!(second - first, Duration::from_secs(30 + 10));
}

#[tokio::test(start_paused = true)]
async fn gives_up_when_the_server_stops_reading() {
    let (mut connections, _stop, _task) = listen(one_channel("deaf"), 8);
    let _server = connections.accept().await;

    // 10s for the write, then 10s before the next attempt.
    accept_after(&mut connections, 20).await;
}

#[tokio::test(start_paused = true)]
async fn stops_while_waiting_to_reconnect() {
    let (server, stop, task) = start(one_channel("waiting")).await;
    drop(server);
    tokio::task::yield_now().await;
    let stopped = Instant::now();

    stop.send(true).unwrap();
    task.await.unwrap();

    assert_eq!(stopped.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn logs_why_the_server_closed() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut server, _stop, _task) = start(one_channel("why")).await;
    register(&mut server).await;

    server.send("ERROR :Closing link").await;
    server.expect_close().await;

    let log = log.0.lock().unwrap();
    assert!(log.contains("network=alpha"), "{log}");
    assert!(log.contains(r#"reason="ERROR: Closing link""#), "{log}");
    assert!(log.contains("delay=10s"), "{log}");
}

#[tokio::test(start_paused = true)]
async fn logs_each_join_once() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let network = network("joined", None, &[("#one", Some("sesame"))]);
    let (mut server, _stop, _task) = start(network).await;
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one sesame").await;
    sync(&mut server).await;
    let joined = || log.0.lock().unwrap().matches("message=joined\n").count();
    assert_eq!(joined(), 0);

    server.send(":finder!f@host.example JOIN #ONE").await;
    sync(&mut server).await;
    assert_eq!(joined(), 1);
    server.send(":finder!f@host.example JOIN #ONE").await;
    sync(&mut server).await;
    assert_eq!(joined(), 1);

    let log = log.0.lock().unwrap();
    let event = "message=joined\nnetwork=alpha\nchannel=#one\n";
    assert!(log.contains(event), "{log}");
    assert!(!log.contains("sesame"), "{log}");
}

#[tokio::test(start_paused = true)]
async fn sends_no_join_once_stopped() {
    let (mut server, stop, _task) = start(one_channel("no-join")).await;
    register(&mut server).await;

    server.welcome("finder").await;
    stop.send(true).unwrap();

    server.expect("QUIT").await;
}

#[tokio::test(start_paused = true)]
async fn a_flooding_server_does_not_starve_joins_or_stop() {
    let names = ["#1", "#2", "#3", "#4", "#5"];
    let network = network("flood", None, &names.map(|name| (name, None)));
    let (mut server, stop, _task) = start_with_buffer(network, 64).await;
    register(&mut server).await;
    server.welcome("finder").await;
    for name in &names[..4] {
        server.expect(&format!("JOIN {name}")).await;
    }

    // The long PONG blocks the client, so the next PING and JOIN are due together.
    let token = "x".repeat(60);
    server.send(format!("PING {token}")).await;
    server.send("PING next").await;
    tokio::time::advance(Duration::from_secs(2)).await;
    server.expect(&format!("PONG {token}")).await;
    server.expect("JOIN #5").await;
    server.expect("PONG next").await;

    stop.send(true).unwrap();
    server.expect_while_flooding("QUIT").await;
}

pub(crate) async fn refuse_nickname(server: &mut FakeServer<DuplexStream>, numeric: &str) {
    server
        .send(format!(
            ":irc.example {numeric} * finder :Nickname is already in use"
        ))
        .await;
}

#[tokio::test(start_paused = true)]
async fn uses_another_nickname_when_taken() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut server, _stop, _task) = start(one_channel("taken")).await;
    register(&mut server).await;

    for (numeric, nickname) in [("433", "finder1"), ("436", "finder2"), ("437", "finder3")] {
        refuse_nickname(&mut server, numeric).await;
        server.expect(&format!("NICK {nickname}")).await;
    }
    server.welcome("finder3").await;
    server.expect("JOIN #one").await;
    // Once registered, this is about a channel.
    server
        .send(":irc.example 437 finder3 #one :Channel is temporarily unavailable")
        .await;
    server.send("PING :next").await;
    server.expect("PONG next").await;

    let log = log.0.lock().unwrap();
    assert!(log.contains(r#"nickname="finder3""#), "{log}");
}

#[tokio::test(start_paused = true)]
async fn fallback_nicknames_fit_in_nine_characters() {
    let mut network = one_channel("long-nickname");
    network.nickname = "abcdefghijkl".to_owned();
    let (mut server, _stop, _task) = start(network).await;
    server.expect("NICK abcdefghijkl").await;
    server.expect("USER abcdefghijkl 0 * abcdefghijkl").await;
    let connected = Instant::now();

    refuse_nickname(&mut server, "433").await;
    server.expect("NICK abcdefgh1").await;
    tokio::time::advance(Duration::from_secs(30)).await;
    refuse_nickname(&mut server, "433").await;
    server.expect("NICK abcdefgh2").await;

    // Trying again does not give the registration more time.
    server.expect_close().await;
    assert_eq!(connected.elapsed(), Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn backs_off_when_every_nickname_is_taken() {
    let (mut connections, _stop, _task) = listen(one_channel("all-taken"), 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;

    for attempt in 1..=9 {
        refuse_nickname(&mut server, "433").await;
        server.expect(&format!("NICK finder{attempt}")).await;
    }
    refuse_nickname(&mut server, "433").await;
    server.expect_close().await;

    let mut server = accept_after(&mut connections, 10).await;
    register(&mut server).await;
}

#[tokio::test(start_paused = true)]
async fn tries_the_configured_nickname_again_after_a_reconnect() {
    let (mut connections, _stop, _task) = listen(one_channel("again"), 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    refuse_nickname(&mut server, "433").await;
    server.expect("NICK finder1").await;
    server.welcome("finder1").await;
    server.expect("JOIN #one").await;
    drop(server);

    let mut server = accept_after(&mut connections, 10).await;

    register(&mut server).await;
}

#[tokio::test(start_paused = true)]
async fn backs_off_when_the_password_is_refused() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let network = network("refused", Some("hunter2"), &[("#one", None)]);
    let (mut connections, _stop, _task) = listen(network, 1024);
    let mut server = connections.accept().await;

    for seconds in [10, 20] {
        server.expect("PASS hunter2").await;
        register(&mut server).await;
        server
            .send(":irc.example 464 finder :Password hunter2 is incorrect")
            .await;
        server.expect_close().await;
        server = accept_after(&mut connections, seconds).await;
    }

    let log = log.0.lock().unwrap();
    assert!(
        log.contains(r#"reason="464: Password <redacted> is incorrect""#),
        "{log}"
    );
    assert!(!log.contains("hunter2"), "{log}");
}

/// Returns once the daemon has read everything sent so far.
pub(crate) async fn sync(server: &mut FakeServer<DuplexStream>) {
    server.send("PING sync").await;
    server.expect("PONG sync").await;
}

/// Lets time pass, second by second so that the daemon's timers fire on time, without
/// the server looking silent.
pub(crate) async fn pass(server: &mut FakeServer<DuplexStream>, seconds: u64) {
    for _ in 0..seconds {
        tokio::time::advance(Duration::from_secs(1)).await;
        sync(server).await;
    }
}

/// Expects a line exactly that long after what was last sent.
pub(crate) async fn expect_after(server: &mut FakeServer<DuplexStream>, line: &str, seconds: u64) {
    sync(server).await;
    let since = Instant::now();
    pass(server, seconds - 1).await;
    server.expect(line).await;
    assert_eq!(since.elapsed(), Duration::from_secs(seconds));
}

async fn kick(server: &mut FakeServer<DuplexStream>, channel: &str, nickname: &str) {
    server
        .send(format!(":op!o@host.example KICK {channel} {nickname} :out"))
        .await;
}

#[tokio::test(start_paused = true)]
async fn logs_and_retries_a_refused_channel() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());

    for numeric in ["403", "405", "471", "473", "474", "475", "477"] {
        let network = network(numeric, None, &[("#one", Some("sesame"))]);
        let (mut server, _stop, _task) = start(network).await;
        register(&mut server).await;
        server.welcome("finder").await;
        server.expect("JOIN #one sesame").await;

        let refusal = format!(":irc.example {numeric} finder #one :No {numeric} with sesame");
        server.send(&refusal).await;
        sync(&mut server).await;
        // Saying it again neither shortens nor lengthens the wait.
        pass(&mut server, 10).await;
        server.send(&refusal).await;
        expect_after(&mut server, "JOIN #one sesame", 20).await;

        let log = log.0.lock().unwrap();
        let reason = format!(r#"reason="No {numeric} with <redacted>""#);
        assert!(log.contains(&reason), "{log}");
        assert!(log.contains("channel=#one"), "{log}");
        assert!(log.contains("delay=30s"), "{log}");
        assert!(!log.contains("delay=60s"), "{log}");
        assert!(!log.contains("sesame"), "{log}");
    }
}

#[tokio::test(start_paused = true)]
async fn one_refused_channel_does_not_affect_the_others() {
    let network = network("one-refused", None, &[("#one", None), ("#two", None)]);
    let (mut server, _stop, _task) = start(network).await;
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;
    server.expect("JOIN #two").await;

    server
        .send(":irc.example 473 finder #one :Invite only")
        .await;
    server.send(":finder!f@host.example JOIN #two").await;

    expect_after(&mut server, "JOIN #one", 30).await;
    server.send(":finder!f@host.example JOIN #one").await;
    pass(&mut server, 120).await;
    sync(&mut server).await;
}

#[tokio::test(start_paused = true)]
async fn waits_before_rejoining_after_a_kick() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut server, _stop, _task) = start(one_channel("kicked")).await;
    join(&mut server).await;

    kick(&mut server, "#one", "finder").await;
    expect_after(&mut server, "JOIN #one", 30).await;
    server.send(":finder!f@host.example JOIN #one").await;
    server
        .send(":finder!f@host.example PART #one :forced")
        .await;
    expect_after(&mut server, "JOIN #one", 60).await;

    let log = log.0.lock().unwrap();
    assert!(log.contains(r#"reason="kicked by op: out""#), "{log}");
    assert!(log.contains(r#"reason="removed: forced""#), "{log}");
}

#[tokio::test(start_paused = true)]
async fn waits_longer_after_repeated_kicks() {
    let (mut server, _stop, _task) = start(one_channel("kicked-again")).await;
    join(&mut server).await;

    for seconds in [30, 60, 120, 240] {
        kick(&mut server, "#one", "finder").await;
        kick(&mut server, "#one", "finder").await;
        expect_after(&mut server, "JOIN #one", seconds).await;
        server.send(":finder!f@host.example JOIN #one").await;
    }

    // Ten minutes in the channel start the delays over.
    sync(&mut server).await;
    pass(&mut server, 600).await;
    kick(&mut server, "#one", "finder").await;
    expect_after(&mut server, "JOIN #one", 30).await;
}

#[tokio::test(start_paused = true)]
async fn ignores_the_kick_of_someone_else() {
    let (mut server, _stop, _task) = start(one_channel("other-kicked")).await;
    join(&mut server).await;

    kick(&mut server, "#one", "PackBot").await;
    server.send(":PackBot!p@host.example PART #one").await;
    kick(&mut server, "#other", "finder").await;
    server.send(":finder!f@host.example JOIN #unknown").await;
    server.send(":finder!f@host.example PART #unknown").await;

    // A rejoin would come before the last answer.
    pass(&mut server, 120).await;
    sync(&mut server).await;
}

#[tokio::test(start_paused = true)]
async fn follows_our_nickname_change() {
    let (mut server, _stop, _task) = start(one_channel("renamed")).await;
    register(&mut server).await;
    server.welcome("finde").await;
    server.expect("JOIN #one").await;
    server.send(":finde!f@host.example JOIN #one").await;

    kick(&mut server, "#one", "finde").await;
    expect_after(&mut server, "JOIN #one", 30).await;
    server.send(":finde!f@host.example JOIN #one").await;

    server.send(":finde!f@host.example NICK :guest").await;
    kick(&mut server, "#one", "finde").await;
    pass(&mut server, 120).await;
    sync(&mut server).await;
    kick(&mut server, "#one", "guest").await;
    expect_after(&mut server, "JOIN #one", 60).await;
}

#[tokio::test(start_paused = true)]
async fn retries_a_join_without_answer() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut server, _stop, _task) = start(one_channel("unanswered")).await;
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;

    expect_after(&mut server, "JOIN #one", 60 + 30).await;
    expect_after(&mut server, "JOIN #one", 60 + 60).await;

    let log = log.0.lock().unwrap();
    assert!(log.contains(r#"reason="no answer to JOIN""#), "{log}");
}

#[tokio::test(start_paused = true)]
async fn matches_channels_whatever_their_case() {
    let network = network("case", None, &[("#Made[1]", None)]);
    let (mut server, _stop, _task) = start(network).await;
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #Made[1]").await;

    server
        .send(":irc.example 474 finder #made{1} :Banned")
        .await;
    expect_after(&mut server, "JOIN #Made[1]", 30).await;
    // Joined, even when a refusal came first.
    server
        .send(":irc.example 474 finder #MADE[1] :Banned")
        .await;
    server.send(":FINDER!f@host.example JOIN #MADE{1}").await;
    pass(&mut server, 120).await;
    sync(&mut server).await;
    kick(&mut server, "#made[1]", "Finder").await;
    expect_after(&mut server, "JOIN #Made[1]", 120).await;
}

#[tokio::test(start_paused = true)]
async fn paces_rejoins() {
    let names = ["#1", "#2", "#3", "#4", "#5", "#6"];
    let network = network("paced-rejoins", None, &names.map(|name| (name, None)));
    let (mut server, _stop, _task) = start(network).await;
    register(&mut server).await;
    server.welcome("finder").await;
    for name in &names[..4] {
        server.expect(&format!("JOIN {name}")).await;
    }
    for name in &names[4..] {
        server.expect(&format!("JOIN {name}")).await;
    }
    for name in names {
        server
            .send(format!(":finder!f@host.example JOIN {name}"))
            .await;
    }

    for name in names {
        kick(&mut server, name, "finder").await;
    }
    expect_after(&mut server, "JOIN #1", 30).await;
    let first = Instant::now();
    for name in &names[1..4] {
        server.expect(&format!("JOIN {name}")).await;
    }
    assert_eq!(first.elapsed(), Duration::ZERO);
    for (name, seconds) in names[4..].iter().zip([2, 4]) {
        server.expect(&format!("JOIN {name}")).await;
        assert_eq!(first.elapsed(), Duration::from_secs(seconds));
    }
}

#[tokio::test(start_paused = true)]
async fn escapes_control_characters_in_logs() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut server, _stop, _task) = start(one_channel("control")).await;
    join(&mut server).await;

    server
        .send(":op!o@host.example KICK #one finder :\x1b[31mred\r\x03")
        .await;
    sync(&mut server).await;

    let log = log.0.lock().unwrap();
    assert!(log.contains(r"\u{1b}[31mred\r\u{3}"), "{log}");
    assert!(!log.contains(['\x1b', '\x03', '\r']), "{log:?}");
}

/// Sends a line from a bot with a full prefix.
pub(crate) async fn say(server: &mut FakeServer<DuplexStream>, bot: &str, to: &str, text: &str) {
    server
        .send(format!(":{bot}!p@host.example PRIVMSG {to} :{text}"))
        .await;
}

#[tokio::test(start_paused = true)]
async fn reports_an_announcement() {
    let network = network("announced", None, &[("#one", None), ("#two", None)]);
    let (mut connections, _stop, _task) = listen(network, 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;
    server.expect("JOIN #two").await;
    let before = SystemTime::now();

    let text = "\x02#7 \x02  3x [1.5K] \x0304,12Some.File.tar\x0f";
    say(&mut server, "PackBot", "#one", text).await;
    say(&mut server, "Other|Bot", "#TWO", "#8 0x [2M] other.mkv").await;
    sync(&mut server).await;

    let expected = [
        ("PackBot", "packbot", 7, "Some.File.tar", 1536),
        ("Other|Bot", "other|bot", 8, "other.mkv", 2 << 20),
    ];
    for (bot, bot_key, number, file_name, size) in expected {
        let pack = connections.packs.try_recv().unwrap();
        assert_eq!(pack.network, "alpha");
        assert_eq!(pack.bot, bot);
        assert_eq!(pack.bot_key, bot_key);
        assert_eq!(pack.announcement.number.get(), number);
        assert_eq!(pack.announcement.file_name, file_name);
        assert_eq!(pack.announcement.approximate_size, size);
        assert!((before..=SystemTime::now()).contains(&pack.last_seen));
    }
    assert_eq!(connections.packs.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test(start_paused = true)]
async fn ignores_what_is_not_an_announcement() {
    let (mut connections, _stop, _task) = listen(one_channel("not-announced"), 1024);
    let mut server = connections.accept().await;
    join(&mut server).await;

    let pack = "#1 1x [1M] a.mkv";
    say(&mut server, "PackBot", "#one", "hello everyone").await;
    say(&mut server, "PackBot", "finder", pack).await;
    say(&mut server, "PackBot", "#other", pack).await;
    for to in ["finder", "#one"] {
        server
            .send(format!(":PackBot!p@host.example NOTICE {to} :{pack}"))
            .await;
    }
    server.send(format!("PRIVMSG #one :{pack}")).await;
    for prefix in [
        "irc.example",
        "PackBot",
        "PackBot!p",
        "PackBot@host.example",
        "!p@host.example",
        "PackBot!@host.example",
        "PackBot!p@",
        "Pack\x02Bot!p@host.example",
        "Pack\tBot!p@host.example",
    ] {
        server.send(format!(":{prefix} PRIVMSG #one :{pack}")).await;
    }
    sync(&mut server).await;

    assert_eq!(connections.packs.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test(start_paused = true)]
async fn follows_the_case_mapping_of_the_network() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let cases = [
        (None, "bot{a}~"),
        (Some("ascii"), "bot[a]^"),
        (Some("rfc1459"), "bot{a}~"),
        (Some("made-up"), "bot[a]^"),
    ];

    for (mapping, key) in cases {
        let test = format!("mapping-{}", mapping.unwrap_or("none"));
        let (mut connections, _stop, _task) = listen(one_channel(&test), 1024);
        let mut server = connections.accept().await;
        join(&mut server).await;
        if let Some(mapping) = mapping {
            server
                .send(format!(
                    ":irc.example 005 finder NICKLEN=30 CASEMAPPING={mapping} :are supported"
                ))
                .await;
        }
        say(&mut server, "Bot[A]^", "#one", "#1 1x [1M] a.mkv").await;
        sync(&mut server).await;
        assert_eq!(connections.packs.try_recv().unwrap().bot_key, key);

        // The next connection starts over with the default.
        drop(server);
        let mut server = accept_after(&mut connections, 10).await;
        join(&mut server).await;
        say(&mut server, "Bot[A]^", "#one", "#1 1x [1M] a.mkv").await;
        sync(&mut server).await;
        assert_eq!(connections.packs.try_recv().unwrap().bot_key, "bot{a}~");
    }

    let log = log.0.lock().unwrap();
    assert!(log.contains(r#"value="made-up""#), "{log}");
}

#[tokio::test(start_paused = true)]
async fn survives_hostile_announcements() {
    let (mut connections, _stop, _task) = listen(one_channel("hostile-packs"), 1024);
    let mut server = connections.accept().await;
    join(&mut server).await;

    let lines: &[&[u8]] = &[
        b"#\xff 1x [1M] a.mkv",
        b"#1 1x [\xfe] a.mkv",
        b"#1 1x [\x0304",
        b"\x03",
        b"#99999999999999999999 1x [1M] a.mkv",
        b"#1 1x [99999999999999999999T] a.mkv",
        b"",
    ];
    for text in lines {
        let line = [b":PackBot!p@host.example PRIVMSG #one :", *text].concat();
        server.send(line).await;
    }
    server.send(":PackBot!p@host.example PRIVMSG #one").await;
    server.send(":PackBot!p@host.example PRIVMSG").await;
    server.send(":irc.example 005").await;
    sync(&mut server).await;
    say(&mut server, "PackBot", "#one", "#1 1x [1M] a.mkv").await;
    sync(&mut server).await;

    let pack = connections.packs.try_recv().unwrap();
    assert_eq!(pack.announcement.file_name, "a.mkv");
    assert_eq!(connections.packs.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test(start_paused = true)]
async fn keeps_the_connection_when_the_queue_is_full() {
    let log = Log::default();
    let _guard = tracing::subscriber::set_default(log.clone());
    let (mut connections, _stop, _task) = listen_with_queue(one_channel("full"), 1024, 1);
    let mut server = connections.accept().await;
    join(&mut server).await;

    say(&mut server, "PackBot", "#one", "#1 1x [1M] a.mkv").await;
    say(&mut server, "PackBot", "#one", "#2 1x [1M] b.mkv").await;
    sync(&mut server).await;

    let pack = connections.packs.try_recv().unwrap();
    assert_eq!(pack.announcement.number.get(), 1);
    let log = log.0.lock().unwrap();
    for field in [
        "message=pack not stored",
        "network=alpha",
        r#"bot="PackBot""#,
        "number=2",
        "reason=no available capacity",
    ] {
        assert!(log.contains(field), "{field}: {log}");
    }
}
