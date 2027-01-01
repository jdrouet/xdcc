use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use aws_lc_rs::digest::{Context, SHA256};
use rusqlite::Connection;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Child;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::download::{head, open};
use crate::fake_bot::{FakeBot, send_large};
use crate::fake_server::{FakeServer, REAL_LIMIT, accept};
use crate::temp_dir;
use crate::web::{TOKEN, answer, get, request, send};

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
    for name in ["xdcc.db", "xdcc.db-wal", "xdcc.db-shm"] {
        let _ = fs::remove_file(dir.join(name));
    }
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
        // The default database is relative to the working directory.
        .current_dir(config.parent().unwrap())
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

async fn announce(server: &mut FakeServer<TcpStream>, channel: &str, text: &str) {
    server
        .send(format!(":PackBot!p@host.example PRIVMSG {channel} :{text}"))
        .await;
}

/// Returns once the daemon has read everything sent so far.
async fn sync(server: &mut FakeServer<TcpStream>) {
    server.send("PING sync").await;
    server.expect("PONG sync").await;
}

async fn terminate(daemon: Child, servers: Vec<FakeServer<TcpStream>>) -> Output {
    kill(&daemon, "-TERM");
    for mut server in servers {
        server.expect("QUIT").await;
    }
    let output = exit(daemon).await;
    assert!(output.status.success(), "{output:?}");
    output
}

// network, bot_key, number, bot, file_name, approximate_size.
type Row = (String, String, u32, String, String, i64);

/// The packs next to `config`, and when each was last seen.
fn stored(config: &Path) -> (Vec<Row>, Vec<i64>) {
    let database = Connection::open(config.with_file_name("xdcc.db")).unwrap();
    let mut query = database
        .prepare(
            "SELECT network, bot_key, number, bot, file_name, approximate_size, last_seen
             FROM packs ORDER BY network, bot_key, number",
        )
        .unwrap();
    query
        .query_map([], |row| {
            let pack = (
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            );
            Ok((pack, row.get::<_, i64>(6)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .unzip()
}

fn row(network: &str, number: u32, file_name: &str) -> Row {
    (
        network.to_owned(),
        "packbot".to_owned(),
        number,
        "PackBot".to_owned(),
        file_name.to_owned(),
        1 << 20,
    )
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_secs().try_into().unwrap()
}

#[tokio::test]
async fn keeps_the_packs_after_a_restart() {
    let (alpha, alpha_config) = network("alpha", "", "").await;
    let (beta, beta_config) = network("beta", "", "").await;
    let config = config_file("restart", &(alpha_config + &beta_config));
    let before = now();

    let daemon = spawn(config.clone(), &[]);
    let mut servers = vec![join(&alpha, "alpha").await, join(&beta, "beta").await];
    for (server, name) in servers.iter_mut().zip(["alpha", "beta"]) {
        announce(server, &format!("#{name}-one"), "#1 1x [1M] one.mkv").await;
        announce(server, &format!("#{name}-two"), "#2 1x [1M] two.mkv").await;
        sync(server).await;
    }
    terminate(daemon, servers).await;

    let (rows, seen) = stored(&config);
    assert_eq!(
        rows,
        [
            row("alpha", 1, "one.mkv"),
            row("alpha", 2, "two.mkv"),
            row("beta", 1, "one.mkv"),
            row("beta", 2, "two.mkv"),
        ]
    );
    let after = now();
    assert!(
        seen.iter().all(|at| (before..=after).contains(at)),
        "{seen:?}"
    );

    let daemon = spawn(config.clone(), &[]);
    let mut servers = vec![join(&alpha, "alpha").await, join(&beta, "beta").await];
    announce(&mut servers[0], "#alpha-two", "#1 1x [1M] one.mkv").await;
    sync(&mut servers[0]).await;
    terminate(daemon, servers).await;

    let (rows_after, seen_after) = stored(&config);
    assert_eq!(rows_after, rows);
    assert!(seen_after[0] >= seen[0], "{seen:?} {seen_after:?}");
    assert_eq!(seen_after[1..], seen[1..]);
}

#[tokio::test]
async fn writes_every_received_pack_before_exit() {
    let (listener, config) = network("alpha", "", "").await;
    let config = config_file("every-pack", &config);
    let daemon = spawn(config.clone(), &[]);
    let mut server = join(&listener, "alpha").await;

    for number in 1..=100 {
        let text = format!("#{number} 1x [1M] file{number}.mkv");
        announce(&mut server, "#alpha-one", &text).await;
    }
    sync(&mut server).await;
    terminate(daemon, vec![server]).await;

    let expected: Vec<_> = (1..=100)
        .map(|number| row("alpha", number, &format!("file{number}.mkv")))
        .collect();
    assert_eq!(stored(&config).0, expected);
}

#[tokio::test]
async fn keeps_its_connections_when_the_database_fails() {
    let (listener, config) = network("alpha", "", "").await;
    let config = config_file("dropped-table", &config);
    let daemon = spawn(config.clone(), &[]);
    let mut server = join(&listener, "alpha").await;
    Connection::open(config.with_file_name("xdcc.db"))
        .unwrap()
        .execute_batch("DROP TABLE packs")
        .unwrap();

    announce(&mut server, "#alpha-one", "#1 1x [1M] one.mkv").await;
    sync(&mut server).await;
    let output = terminate(daemon, vec![server]).await;

    let log = String::from_utf8(output.stderr).unwrap();
    assert!(log.contains("pack not stored"), "{log}");
}

#[tokio::test]
async fn stops_when_the_database_is_locked() {
    let (listener, config) = network("alpha", "", "").await;
    let config = config_file("locked", &config);
    let daemon = spawn(config.clone(), &[]);
    let mut server = join(&listener, "alpha").await;
    let database = Connection::open(config.with_file_name("xdcc.db")).unwrap();
    database.execute_batch("BEGIN IMMEDIATE").unwrap();

    announce(&mut server, "#alpha-one", "#1 1x [1M] one.mkv").await;
    sync(&mut server).await;
    let output = terminate(daemon, vec![server]).await;

    let log = String::from_utf8(output.stderr).unwrap();
    assert!(log.contains("packs still queued may be lost"), "{log}");
}

#[tokio::test]
async fn stops_when_the_database_cannot_be_opened() {
    let (_listener, config) = network("alpha", "", "").await;
    let content = "database = \"missing/xdcc.db\"\n".to_owned() + &config;

    let output = exit(spawn(config_file("unopened", &content), &[])).await;

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let shown = String::from_utf8(output.stderr).unwrap();
    assert!(shown.contains("missing/xdcc.db"), "{shown}");
}

const WEB: &str = "[web]\nlisten = \"127.0.0.1:0\"\ntoken_env = \"XDCC_TEST_TOKEN\"\n";

/// The address the daemon logs, and the whole log once it has exited.
async fn web_address(daemon: &mut Child) -> (SocketAddr, JoinHandle<String>) {
    let mut lines = BufReader::new(daemon.stderr.take().unwrap()).lines();
    let mut log = String::new();
    let found = async {
        loop {
            let line = lines.next_line().await.unwrap().expect("no web address");
            log.push_str(&line);
            log.push('\n');
            if let Some((_, address)) = line.split_once("web UI on http://") {
                break address.parse().unwrap();
            }
        }
    };
    let address = timeout(REAL_LIMIT, found).await.expect("no web address");
    let rest = tokio::spawn(async move {
        while let Some(line) = lines.next_line().await.unwrap() {
            log.push_str(&line);
            log.push('\n');
        }
        log
    });
    (address, rest)
}

async fn assert_no_token(output: Output, log: JoinHandle<String>) {
    let shown = String::from_utf8(output.stdout).unwrap() + &log.await.unwrap();
    assert!(!shown.contains(TOKEN), "{shown}");
}

#[tokio::test]
async fn finds_an_announced_pack_through_the_api() {
    let (listener, config) = network("alpha", "", "").await;
    let config = config_file("api", &(WEB.to_owned() + &config));
    let mut daemon = spawn(config, &[("XDCC_TEST_TOKEN", TOKEN)]);
    let (address, log) = web_address(&mut daemon).await;
    let mut server = join(&listener, "alpha").await;
    announce(&mut server, "#alpha-one", "#1 1x [1M] one.mkv").await;

    // Nothing tells when the pack is stored, so ask until it is.
    let found = async {
        loop {
            let answer = get(address, "/api/packs?q=one").await;
            assert_eq!(answer.status, 200, "{}", answer.body);
            if answer.body.contains("\"file_name\":\"one.mkv\"") {
                break;
            }
        }
    };
    timeout(REAL_LIMIT, found).await.expect("pack not found");

    let output = terminate(daemon, vec![server]).await;
    assert_no_token(output, log).await;
}

#[tokio::test]
async fn joins_with_the_web_ui_off() {
    let (listener, config) = network("alpha", "", "").await;
    let daemon = spawn(config_file("web-off", &config), &[]);
    let server = join(&listener, "alpha").await;

    let output = terminate(daemon, vec![server]).await;

    let log = String::from_utf8(output.stderr).unwrap();
    assert!(log.contains("web UI off"), "{log}");
}

#[tokio::test]
async fn stops_when_the_web_port_is_taken() {
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = taken.local_addr().unwrap();
    let (_listener, config) = network("alpha", "", "").await;
    let web = WEB.replace("127.0.0.1:0", &address.to_string());
    let config = config_file("taken-port", &(web + &config));

    let output = exit(spawn(config, &[("XDCC_TEST_TOKEN", TOKEN)])).await;

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let shown = String::from_utf8(output.stderr).unwrap();
    let expected = format!("cannot listen on {address}: ");
    assert!(shown.starts_with(&expected), "{shown}");
    assert!(!shown.contains(TOKEN), "{shown}");
}

#[tokio::test]
async fn finishes_a_request_when_stopped() {
    let (listener, config) = network("alpha", "", "").await;
    let config = config_file("stopped-request", &(WEB.to_owned() + &config));
    let mut daemon = spawn(config, &[("XDCC_TEST_TOKEN", TOKEN)]);
    let (address, log) = web_address(&mut daemon).await;
    let mut server = join(&listener, "alpha").await;
    let bearer = format!("Bearer {TOKEN}");
    let request = request("GET", "/api/token", Some(&bearer));
    let (start, end) = request.split_at(request.len() / 2);
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(start.as_bytes()).await.unwrap();
    // Connections are accepted in order, so the first one is being served.
    assert_eq!(get(address, "/api/token").await.status, 204);

    kill(&daemon, "-TERM");
    server.expect("QUIT").await;
    drop(server);
    stream.write_all(end.as_bytes()).await.unwrap();
    let mut response = String::new();
    let read = timeout(REAL_LIMIT, stream.read_to_string(&mut response)).await;
    read.expect("no answer").unwrap();

    assert_eq!(answer("/api/token", &response).status, 204);
    let output = exit(daemon).await;
    assert!(output.status.success(), "{output:?}");
    assert_no_token(output, log).await;
}

const DOWNLOAD: &str = "/api/download?network=alpha&bot=PackBot&number=1";
const MIB: u64 = 1024 * 1024;

/// A daemon that indexed a pack of a bot on loopback.
struct Relay {
    daemon: Child,
    server: FakeServer<TcpStream>,
    address: SocketAddr,
    log: JoinHandle<String>,
    dir: PathBuf,
}

/// Asks the API until the search for `word` finds `file_name`.
async fn indexed(address: SocketAddr, word: &str, file_name: &str) {
    let expected = format!("\"file_name\":\"{file_name}\"");
    let found = async {
        loop {
            let answer = get(address, &format!("/api/packs?q={word}")).await;
            assert_eq!(answer.status, 200, "{}", answer.body);
            if answer.body.contains(&expected) {
                break;
            }
        }
    };
    timeout(REAL_LIMIT, found).await.expect("pack not found");
}

async fn relay(test: &str) -> Relay {
    let (listener, config) = network("alpha", "allow_private_addresses = true", "").await;
    let config = config_file(test, &(WEB.to_owned() + &config));
    let dir = config.parent().unwrap().to_owned();
    let mut daemon = spawn(config, &[("XDCC_TEST_TOKEN", TOKEN)]);
    let (address, log) = web_address(&mut daemon).await;
    let mut server = join(&listener, "alpha").await;
    announce(&mut server, "#alpha-one", "#1 1x [1M] one.mkv").await;
    indexed(address, "one", "one.mkv").await;
    Relay {
        daemon,
        server,
        address,
        log,
        dir,
    }
}

impl Relay {
    /// Downloads a file of `size` bytes. Returns the client, before it read anything,
    /// and the side of the bot.
    async fn download(&mut self, size: u64) -> (TcpStream, TcpStream) {
        let bot = FakeBot::bind().await;
        let client = open(self.address, DOWNLOAD).await;
        self.server.expect("PRIVMSG PackBot :XDCC SEND #1").await;
        let offer = bot.offer_line(size.try_into().unwrap());
        announce(&mut self.server, "finder", &offer).await;
        (client, bot.accept().await)
    }

    /// Stops the daemon and returns everything it logged.
    async fn stop(self) -> String {
        let output = terminate(self.daemon, vec![self.server]).await;
        let log = self.log.await.unwrap();
        let shown = String::from_utf8(output.stdout).unwrap() + &log;
        assert!(!shown.contains(TOKEN), "{shown}");
        log
    }
}

/// The line of the log that ends a download.
fn assert_logged(log: &str, message: &str, fields: &str) {
    let line = log.lines().find(|line| line.contains(message));
    let line = line.unwrap_or_else(|| panic!("no {message:?} in {log}"));
    assert!(line.contains(fields), "{line}");
}

/// The resident memory of a process, in KiB.
fn rss(pid: u32) -> u64 {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

async fn read_some(client: &mut TcpStream, buffer: &mut [u8]) -> usize {
    let read = timeout(REAL_LIMIT, client.read(buffer)).await;
    read.expect("the download stalled").unwrap()
}

async fn relays_without_keeping(test: &str, size: u64) {
    let mut relay = relay(test).await;
    let pid = relay.daemon.id().unwrap();
    let start = rss(pid);
    let since = Instant::now();
    let (mut client, stream) = relay.download(size).await;
    let bot = tokio::spawn(send_large(stream, size));
    let answer = head(&mut client, DOWNLOAD).await;
    assert_eq!(answer.status, 200);
    let length = format!("content-length: {size}");
    assert!(answer.head.contains(&length), "{}", answer.head);

    let mut hash = Context::new(&SHA256);
    let mut buffer = vec![0; 64 * 1024];
    let mut received = 0;
    let mut sample = 16 * MIB;
    let (mut first, mut max) = (0, start);
    let mut midway = false;
    loop {
        let read = read_some(&mut client, &mut buffer).await;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        received += read as u64;
        if received >= sample {
            let now = rss(pid);
            if first == 0 {
                first = now;
            }
            max = max.max(now);
            sample += 16 * MIB;
        }
        if !midway && received >= size / 2 {
            midway = true;
            sync(&mut relay.server).await;
            announce(&mut relay.server, "#alpha-one", "#2 1x [1M] two.mkv").await;
            indexed(relay.address, "two", "two.mkv").await;
        }
    }
    let took = since.elapsed();

    assert_eq!(received, size);
    let sent = timeout(REAL_LIMIT, bot).await.expect("the bot is stuck");
    assert_eq!(hash.finish().as_ref(), sent.unwrap().unwrap());
    let growth = max - first;
    eprintln!("{size} bytes in {took:?}, RSS in KiB: start {start}, max {max}, growth {growth}");
    assert!(growth < 32 * 1024, "{growth} KiB");

    let mut kept = 0;
    for entry in fs::read_dir(&relay.dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        assert!(name == "xdcc.toml" || name.starts_with("xdcc.db"), "{name}");
        kept += entry.metadata().unwrap().len();
    }
    assert!(kept < MIB, "{kept}");
    let log = relay.stop().await;
    assert_logged(&log, "download complete", &format!("size={size}"));
}

#[tokio::test]
async fn relays_a_large_file_without_keeping_it() {
    relays_without_keeping("large", 256 * MIB).await;
}

#[tokio::test]
#[ignore = "relays more than 4 GiB"]
async fn relays_more_than_4_gib_without_keeping_it() {
    relays_without_keeping("huge", 4096 * MIB + MIB).await;
}

#[tokio::test]
async fn logs_a_download_the_bot_cuts() {
    let mut relay = relay("cut").await;
    let (mut client, mut stream) = relay.download(2 * MIB).await;
    stream.write_all(&vec![0; 1 << 20]).await.unwrap();
    assert_eq!(head(&mut client, DOWNLOAD).await.status, 200);
    let mut body = vec![0; 1 << 20];
    let read = timeout(REAL_LIMIT, client.read_exact(&mut body)).await;
    read.expect("the download stalled").unwrap();

    drop(stream);

    assert_eq!(read_some(&mut client, &mut body).await, 0);
    let log = relay.stop().await;
    assert_logged(&log, "download failed", "received=1048576 size=2097152");
}

/// `SIGTERM` while a bot is sending, to a reader that takes it all or none of it.
async fn quits_during_a_download(test: &str, reading: bool) {
    let mut relay = relay(test).await;
    let (mut client, stream) = relay.download(4096 * MIB).await;
    let bot = tokio::spawn(send_large(stream, 4096 * MIB));
    assert_eq!(head(&mut client, DOWNLOAD).await.status, 200);
    let mut buffer = vec![0; 64 * 1024];
    assert!(read_some(&mut client, &mut buffer).await > 0);
    // A stalled reader keeps its connection open until the daemon is gone.
    let (reader, stalled) = if reading {
        let reader = tokio::spawn(async move {
            // A reset ends it as well as a close.
            while client.read(&mut buffer).await.is_ok_and(|read| read > 0) {}
        });
        (Some(reader), None)
    } else {
        (None, Some(client))
    };

    let log = relay.stop().await;

    assert_logged(&log, "download failed", "size=4294967296");
    if let Some(reader) = reader {
        timeout(REAL_LIMIT, reader).await.unwrap().unwrap();
    }
    let sent = timeout(REAL_LIMIT, bot).await.expect("the bot is stuck");
    assert!(sent.unwrap().is_err());
    drop(stalled);
}

#[tokio::test]
async fn quits_on_sigterm_while_relaying() {
    quits_during_a_download("sigterm-relaying", true).await;
}

#[tokio::test]
async fn quits_on_sigterm_with_a_stalled_reader() {
    quits_during_a_download("sigterm-stalled", false).await;
}

/// Removes what the image test created, also when it fails.
struct Cleanup {
    containers: [String; 2],
    volume: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let remove = |args: &[&str]| drop(Command::new("docker").args(args).output());
        for container in &self.containers {
            remove(&["rm", "-f", container]);
        }
        remove(&["volume", "rm", &self.volume]);
    }
}

async fn docker(args: &[&str]) -> String {
    let command = tokio::process::Command::new("docker")
        .args(args)
        .kill_on_drop(true)
        .output();
    let output = timeout(REAL_LIMIT, command).await;
    let output = output.expect("docker did not answer").unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// The daemon in a container, in the foreground so that its exit status is ours.
fn run_image(container: &str, volume: &str, config: &Path) -> Child {
    tokio::process::Command::new("docker")
        .args(["run", "--name", container, "--network", "host"])
        .args(["-e", &format!("XDCC_TEST_TOKEN={TOKEN}")])
        .args(["-v", &format!("{volume}:/data")])
        .args(["-v", &format!("{}:/etc/xdcc.toml:ro", config.display())])
        .arg("xdcc")
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn assert_serves_the_page(address: SocketAddr) {
    // A Docker desktop forwards the port of a host network container a moment late.
    let up = async { while TcpStream::connect(address).await.is_err() {} };
    timeout(REAL_LIMIT, up).await.expect("no web port");
    for (path, status) in [("/api/token", 401), ("/", 200)] {
        let request = request("GET", path, None);
        let response = timeout(REAL_LIMIT, send(address, request.as_bytes())).await;
        let answered = answer(path, &response.expect("no answer"));
        assert_eq!(answered.status, status, "{path}");
    }
    assert_eq!(get(address, "/api/token").await.status, 204);
    let page = get(address, "/").await.body;
    assert!(
        page.contains("<title>Search packs - xdcc</title>"),
        "{page}"
    );
}

async fn stop_image(container: &str, daemon: Child, mut server: FakeServer<TcpStream>) {
    let stop = async {
        server.expect("QUIT").await;
        drop(server);
    };
    let args = ["stop", container];
    tokio::join!(docker(&args), stop);

    let status = exit(daemon).await.status;
    assert!(status.success(), "{status}");
}

#[tokio::test]
#[ignore = "needs the xdcc Docker image"]
async fn the_image_keeps_the_index_and_quits_on_stop() {
    let user = docker(&["image", "inspect", "-f", "{{.Config.User}}", "xdcc"]).await;
    assert_eq!(user.trim(), "65532");

    let (listener, config) = network("alpha", "", "").await;
    // Host networking: the port must be free here, and is chosen before the daemon starts.
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = free.local_addr().unwrap();
    drop(free);
    let web = WEB.replace("127.0.0.1:0", &address.to_string());
    let config = config_file("image", &(web + &config));
    // The image runs as another user.
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();
    let id = std::process::id();
    let cleanup = Cleanup {
        containers: [format!("xdcc-test-{id}-1"), format!("xdcc-test-{id}-2")],
        volume: format!("xdcc-test-{id}"),
    };
    let [first, second] = &cleanup.containers;

    let daemon = run_image(first, &cleanup.volume, &config);
    let mut server = join(&listener, "alpha").await;
    announce(&mut server, "#alpha-one", "#1 1x [1M] one.mkv").await;
    sync(&mut server).await;
    assert_serves_the_page(address).await;
    stop_image(first, daemon, server).await;
    docker(&["rm", first]).await;

    let daemon = run_image(second, &cleanup.volume, &config);
    let server = join(&listener, "alpha").await;
    stop_image(second, daemon, server).await;

    let dir = config.parent().unwrap().display().to_string();
    docker(&["cp", &format!("{second}:/data/."), &dir]).await;
    assert_eq!(stored(&config).0, [row("alpha", 1, "one.mkv")]);

    let docs = config.with_file_name("xdcc-daemon");
    // Left by an earlier run.
    let _ = fs::remove_dir_all(&docs);
    docker(&["cp", &format!("{second}:/usr/share/doc/xdcc-daemon"), &dir]).await;
    assert_licenses(&docs);
}

fn assert_licenses(docs: &Path) {
    let license = fs::read_to_string(docs.join("LICENSE")).unwrap();
    assert_eq!(license, include_str!("../../../../LICENSE"));

    let licenses = docs.join("licenses");
    let aws = fs::read_dir(&licenses)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("aws-lc-sys-"))
        .expect("no aws-lc-sys licenses");
    let aws = fs::read_to_string(aws.join("LICENSE")).unwrap();
    assert!(aws.contains("The OpenSSL Project"), "{aws}");

    for file in [
        "musl/COPYRIGHT",
        "rust/COPYRIGHT.html.gz",
        "rust/MIT.txt",
        "rust/Apache-2.0.txt",
        "rust/BSD-2-Clause.txt",
        "rust/Unicode-3.0.txt",
        "rust/LLVM-exception.txt",
        "rust/NCSA.txt",
    ] {
        let size = fs::metadata(licenses.join(file)).map(|data| data.len());
        assert!(size.is_ok_and(|size| size > 0), "{file}");
    }
}
