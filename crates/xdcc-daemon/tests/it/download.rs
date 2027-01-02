//! `GET /api/download`, through the daemon, with a fake server and fake bots.

use std::fs;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use aws_lc_rs::digest::{Context, SHA256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::{JoinError, JoinHandle, yield_now};
use tokio::time::timeout;
use xdcc_daemon::announcement::Announcement;
use xdcc_daemon::config::Config;
use xdcc_daemon::index::{Index, Pack};
use xdcc_daemon::search::Reader;
use xdcc_daemon::web::Server;

use crate::fake_bot::{FakeBot, acked, file, finish, sha256};
use crate::fake_server::{FakeServer, REAL_LIMIT, accept};
use crate::temp_dir;
use crate::web::{Answer, TOKEN, answer, get, request, send};

const NETWORKS: [&str; 3] = ["alpha", "beta", "gamma"];
const SEND: &str = "PRIVMSG PackBot :XDCC SEND #12";
const REMOVE: &str = "PRIVMSG PackBot :XDCC REMOVE 12";
const CANCEL: &str = "PRIVMSG PackBot :XDCC CANCEL";
const SIZE: usize = 1024 * 1024;
/// Enough turns of the runtime for what is ready to happen.
const YIELDS: usize = 10_000;

struct Daemon {
    /// One per network, in the order of `NETWORKS`.
    servers: Vec<FakeServer<TcpStream>>,
    address: SocketAddr,
    stop: watch::Sender<bool>,
    run: JoinHandle<Result<(), JoinError>>,
}

/// A daemon that joined three networks and indexed packs of a few bots.
async fn start(test: &str, allow_private: bool) -> Daemon {
    let dir = temp_dir("download", test);
    for name in ["packs.db", "packs.db-wal", "packs.db-shm"] {
        let _ = fs::remove_file(dir.join(name));
    }
    fs::write(dir.join("token"), TOKEN).unwrap();
    let mut config = format!(
        "[web]\nlisten = \"127.0.0.1:0\"\ntoken_file = {:?}\n",
        dir.join("token")
    );
    let mut listeners = Vec::new();
    for network in NETWORKS {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        config += &format!(
            "[networks.{network}]\nhost = \"127.0.0.1\"\nport = {port}\ntls = false\n\
             nickname = \"finder\"\nallow_private_addresses = {allow_private}\n\
             [[networks.{network}.channels]]\nname = \"#made-up\"\n"
        );
        listeners.push(listener);
    }
    fs::write(dir.join("xdcc.toml"), config).unwrap();
    let mut config = Config::load(&dir.join("xdcc.toml")).unwrap();
    let database = dir.join("packs.db");
    let index = Index::open(&database).unwrap();
    for network in NETWORKS.into_iter().chain(["removed"]) {
        for bot in ["PackBot", "a", "b", "c"] {
            let announcement = Announcement::parse("#12 1x [1M] made-up.mkv").unwrap();
            index
                .record(&Pack {
                    network: network.to_owned(),
                    bot: bot.to_owned(),
                    bot_key: bot.to_lowercase(),
                    announcement,
                    last_seen: SystemTime::now(),
                })
                .unwrap();
        }
    }
    let web = config.web.take().unwrap();
    let server = Server::bind(web, Reader::open(&database).unwrap()).unwrap();
    let address = server.local_addr().unwrap();
    let (stop, stopped) = watch::channel(false);
    let run = tokio::spawn(xdcc_daemon::run(config, index, Some(server), stopped));
    let mut servers = Vec::new();
    for listener in listeners {
        let mut server = FakeServer::real_time(accept(&listener).await);
        server.expect("NICK finder").await;
        server.expect("USER finder 0 * finder").await;
        server.welcome("finder").await;
        server.expect("JOIN #made-up").await;
        server.send(":finder!f@host.example JOIN #made-up").await;
        servers.push(server);
    }
    Daemon {
        servers,
        address,
        stop,
        run,
    }
}

fn path(network: &str, bot: &str) -> String {
    format!("/api/download?network={network}&bot={bot}&number=12")
}

/// A request that is only given up by aborting it: the tests move the clock.
fn ask(address: SocketAddr, path: String) -> JoinHandle<Answer> {
    tokio::spawn(async move {
        let bearer = format!("Bearer {TOKEN}");
        let request = request("GET", &path, Some(&bearer));
        answer(&path, &send(address, request.as_bytes()).await)
    })
}

/// Reads the head of a response, leaving the body in the stream.
pub(crate) async fn head(stream: &mut TcpStream, path: &str) -> Answer {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.expect("no head"));
    }
    answer(path, std::str::from_utf8(&head).unwrap())
}

pub(crate) async fn open(address: SocketAddr, path: &str) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let bearer = format!("Bearer {TOKEN}");
    let request = request("GET", path, Some(&bearer));
    stream.write_all(request.as_bytes()).await.unwrap();
    stream
}

/// What is left of the body, until the daemon closes.
async fn rest(client: &mut TcpStream) -> Vec<u8> {
    let mut rest = Vec::new();
    let read = timeout(REAL_LIMIT, client.read_to_end(&mut rest)).await;
    // A reset is as good as a close.
    let _ = read.expect("the daemon did not close");
    rest
}

fn assert_open(client: &TcpStream) {
    let error = client.try_read(&mut [0]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
}

async fn closed(mut stream: TcpStream) {
    let mut acks = Vec::new();
    let read = timeout(REAL_LIMIT, stream.read_to_end(&mut acks)).await;
    let _ = read.expect("the daemon did not close the bot");
}

impl Daemon {
    async fn sync(&mut self) {
        for server in &mut self.servers {
            server.send("PING sync").await;
            server.expect("PONG sync").await;
        }
    }

    /// Moves the clock by less than the silence limit of the servers.
    async fn later(&mut self, seconds: u64) {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::time::resume();
        self.sync().await;
    }

    async fn says(&mut self, command: &str, text: &str) {
        self.servers[0]
            .send(format!(":PackBot!p@host.example {command} finder :{text}"))
            .await;
    }

    /// Asks for the pack of `PackBot` on the first network, up to its offer.
    async fn offered(&mut self, offer: &str) {
        self.servers[0].expect(SEND).await;
        self.says("PRIVMSG", offer).await;
    }

    /// A download whose bot sent `sent` of `size` bytes, all read by the client.
    async fn running(&mut self, size: usize, sent: usize) -> (TcpStream, TcpStream) {
        let bot = FakeBot::bind().await;
        let path = path("alpha", "PackBot");
        let mut client = open(self.address, &path).await;
        self.offered(&bot.offer_line(size)).await;
        let mut stream = bot.accept().await;
        stream.write_all(&file(sent)).await.unwrap();
        assert_eq!(head(&mut client, &path).await.status, 200);
        let mut body = vec![0; sent];
        client.read_exact(&mut body).await.unwrap();
        (client, stream)
    }

    /// Like `running`, for a download resumed at `from`.
    async fn resumed(&mut self, from: usize, sent: usize) -> (TcpStream, TcpStream) {
        let bot = FakeBot::bind().await;
        let path = expecting("made-up.mkv", &SIZE.to_string());
        let range = format!("bytes={from}-");
        let mut client = open_ranges(self.address, &path, &[&range]).await;
        self.offered(&bot.offer_line(SIZE)).await;
        self.resumes(&bot, from, from).await;
        let mut stream = bot.accept().await;
        stream.write_all(&file(SIZE)[from..sent]).await.unwrap();
        assert_eq!(head(&mut client, &path).await.status, 206);
        let mut body = vec![0; sent - from];
        client.read_exact(&mut body).await.unwrap();
        (client, stream)
    }

    async fn withdrawn(&mut self) {
        self.servers[0].expect(REMOVE).await;
        self.servers[0].expect(CANCEL).await;
    }
}

#[tokio::test]
async fn relays_the_exact_file_and_frees_the_bot() {
    let mut daemon = start("exact", true).await;
    let path = path("alpha", "PackBot");

    for _ in 0..2 {
        let bot = FakeBot::bind().await;
        let mut client = open(daemon.address, &path).await;
        daemon.offered(&bot.offer_line(SIZE)).await;
        let mut stream = bot.accept().await;
        let sent = tokio::spawn(async move {
            stream.write_all(&file(SIZE)).await.unwrap();
            acked(&mut stream, SIZE).await;
            finish(stream).await;
        });

        let answer = head(&mut client, &path).await;
        let body = rest(&mut client).await;

        assert_eq!(answer.status, 200);
        for header in [
            "content-length: 1048576",
            "content-type: application/octet-stream",
            "content-disposition: attachment; filename=\"made-up.mkv\"; \
             filename*=UTF-8''made-up.mkv",
        ] {
            assert!(answer.head.contains(header), "{}", answer.head);
        }
        assert_eq!(body.len(), SIZE);
        assert_eq!(sha256(&body), sha256(&file(SIZE)));
        sent.await.unwrap();
    }
}

#[tokio::test]
async fn keeps_a_hostile_name_inside_its_header() {
    let mut daemon = start("names", true).await;
    let path = path("alpha", "PackBot");
    for (name, disposition) in [
        (
            "\"..\\..\\dir/a\"b;c\u{202e} \u{e9}.mkv\"",
            "filename=\"a_b;c _.mkv\"; filename*=UTF-8''a_b%3Bc%20%C3%A9.mkv\r\n",
        ),
        (
            "\"x\u{1}y%'*.mkv\"",
            "filename=\"xy%'_.mkv\"; filename*=UTF-8''xy%25%27_.mkv\r\n",
        ),
        ("..", "filename=\"pack-12\"; filename*=UTF-8''pack-12\r\n"),
    ] {
        let bot = FakeBot::bind().await;
        let mut client = open(daemon.address, &path).await;
        daemon.offered(&bot.offer_line_named(name, 2)).await;
        let mut stream = bot.accept().await;
        stream.write_all(b"ok").await.unwrap();
        stream.shutdown().await.unwrap();

        let answer = head(&mut client, &path).await;

        let expected = format!("content-disposition: attachment; {disposition}");
        let head = format!("{}\r\n", answer.head.trim_end());
        assert!(head.contains(&expected), "{head}");
        assert_eq!(rest(&mut client).await, b"ok");
        closed(stream).await;
    }
}

#[tokio::test]
async fn names_what_stops_a_download_before_it_starts() {
    let mut daemon = start("errors", true).await;
    let address = daemon.address;
    let error = |code: &str| format!("{{\"error\":\"{code}\"}}");

    let unauthorized = request("GET", &path("alpha", "PackBot"), None);
    let refused = send(address, unauthorized.as_bytes()).await;
    assert!(refused.starts_with("HTTP/1.1 401 "), "{refused}");
    for query in [
        "",
        "?bot=PackBot&number=12",
        "?network=alpha&number=12",
        "?network=alpha&bot=PackBot",
        "?network=alpha&bot=&number=12",
        "?network=alpha&bot=PackBot&number=0",
        "?network=alpha&bot=PackBot&number=-1",
        "?network=alpha&bot=PackBot&number=twelve",
        "?network=alpha&bot=PackBot&number=4294967296",
    ] {
        let found = get(address, &format!("/api/download{query}")).await;
        assert_eq!(
            (found.status, found.body),
            (400, error("invalid_pack")),
            "{query}"
        );
    }
    let found = get(address, &path("alpha", "OtherBot")).await;
    assert_eq!((found.status, found.body), (404, error("unknown_pack")));
    // Indexed, on a network that is no longer configured.
    let found = get(address, &path("removed", "PackBot")).await;
    assert_eq!((found.status, found.body), (503, error("network_down")));
    // None of these reached a bot.
    daemon.sync().await;

    let asked = ask(address, path("alpha", "PackBot"));
    daemon.servers[0].expect(SEND).await;
    let busy = get(address, &path("alpha", "PackBot")).await;
    assert_eq!((busy.status, busy.body), (409, error("bot_busy")));
    daemon.servers[0]
        .send(":irc.example 401 finder PackBot :No such nick")
        .await;
    let found = asked.await.unwrap();
    assert_eq!((found.status, found.body), (502, error("bot_offline")));

    let refusals = [
        ("Invalid Pack Number", error("no_such_pack"), false),
        (
            "All Slots Full, Added you to the main queue",
            r#"{"error":"bot_queued","message":"All Slots Full, Added you to the main queue"}"#
                .to_owned(),
            true,
        ),
        (
            "\u{2}XDCC SEND denied\u{f}, join \"#a\\b\"",
            r##"{"error":"bot_refused","message":"XDCC SEND denied, join \"#a\\b\""}"##.to_owned(),
            false,
        ),
    ];
    for (said, body, withdraws) in refusals {
        let asked = ask(address, path("alpha", "PackBot"));
        daemon.servers[0].expect(SEND).await;
        daemon.says("NOTICE", said).await;
        let found = asked.await.unwrap();
        assert_eq!((found.status, found.body), (502, body), "{said}");
        if withdraws {
            daemon.withdrawn().await;
            daemon.later(30).await;
        }
        daemon.later(20).await;
    }

    // The network is gone.
    drop(daemon.servers.remove(2));
    let found = ask(address, path("gamma", "PackBot")).await.unwrap();
    assert_eq!((found.status, found.body), (503, error("network_down")));
}

#[tokio::test]
async fn gives_up_on_a_silent_bot() {
    let mut daemon = start("silent", true).await;

    for (said, body) in [
        (None, r#"{"error":"bot_silent"}"#),
        (
            Some("hold on"),
            r#"{"error":"bot_silent","message":"hold on"}"#,
        ),
    ] {
        let asked = ask(daemon.address, path("alpha", "PackBot"));
        daemon.servers[0].expect(SEND).await;
        if let Some(said) = said {
            daemon.says("NOTICE", said).await;
        }
        // Past the limit of other connections.
        daemon.later(50).await;
        assert!(!asked.is_finished());
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::time::resume();

        let found = asked.await.unwrap();

        assert_eq!((found.status, found.body.as_str()), (504, body));
        daemon.withdrawn().await;
        daemon.later(30).await;
    }
}

#[tokio::test]
async fn refuses_a_private_address_without_connecting() {
    let mut daemon = start("private", false).await;
    let bot = FakeBot::bind().await;

    let asked = ask(daemon.address, path("alpha", "PackBot"));
    daemon.offered(&bot.offer_line(SIZE)).await;
    let found = asked.await.unwrap();

    assert_eq!(found.status, 502);
    assert_eq!(found.body, r#"{"error":"address_refused"}"#);
    daemon.withdrawn().await;
    // The first connection the bot gets is this one.
    let probe = TcpStream::connect(bot.address()).await.unwrap();
    let accepted = bot.accept().await;
    assert_eq!(accepted.peer_addr().unwrap(), probe.local_addr().unwrap());
}

/// After each failure the bot can be asked again, and at the end no download is counted.
#[tokio::test]
async fn frees_the_bot_and_the_download_after_every_failure() {
    let mut daemon = start("failures", true).await;
    let address = daemon.address;

    // No file at all: a passive offer, nobody listening, and a bot that hangs up.
    let gone = FakeBot::bind().await.offer_line(SIZE);
    let mute = FakeBot::bind().await;
    for (offer, code) in [
        (
            "\u{1}DCC SEND f 2130706433 0 1 7\u{1}".to_owned(),
            "offer_refused",
        ),
        (gone, "transfer_failed"),
        (mute.offer_line(SIZE), "transfer_failed"),
    ] {
        let asked = ask(address, path("alpha", "PackBot"));
        daemon.offered(&offer).await;
        if offer.contains(&mute.address().port().to_string()) {
            drop(mute.accept().await);
        }
        let found = asked.await.unwrap();
        assert_eq!(found.status, 502, "{offer}");
        assert_eq!(found.body, format!("{{\"error\":\"{code}\"}}"), "{offer}");
        daemon.withdrawn().await;
        daemon.later(30).await;
    }

    // The bot stops early: fewer bytes than announced.
    let (mut client, mut stream) = daemon.running(SIZE, SIZE / 2).await;
    stream.shutdown().await.unwrap();
    assert!(rest(&mut client).await.is_empty());
    closed(stream).await;
    daemon.later(20).await;

    // One byte more than announced: the end is never sent.
    let bot = FakeBot::bind().await;
    let mut client = open(address, &path("alpha", "PackBot")).await;
    daemon.offered(&bot.offer_line(SIZE)).await;
    let mut stream = bot.accept().await;
    let sent = tokio::spawn(async move {
        stream.write_all(&file(SIZE)).await.unwrap();
        acked(&mut stream, SIZE).await;
        stream.write_all(b"x").await.unwrap();
        closed(stream).await;
    });
    assert_eq!(
        head(&mut client, &path("alpha", "PackBot")).await.status,
        200
    );
    assert!(rest(&mut client).await.len() < SIZE);
    sent.await.unwrap();
    daemon.later(20).await;

    // The bot goes silent. Other connections keep their own limit.
    let (mut client, stream) = daemon.running(SIZE, SIZE / 2).await;
    let mut half = TcpStream::connect(address).await.unwrap();
    half.write_all(b"GET /api/download HTTP/1.1\r\n")
        .await
        .unwrap();
    assert_eq!(get(address, "/api/token").await.status, 204);
    daemon.later(16).await;
    assert!(rest(&mut half).await.is_empty());
    daemon.later(50).await;
    daemon.later(50).await;
    assert_open(&client);
    daemon.later(10).await;
    assert!(rest(&mut client).await.is_empty());
    closed(stream).await;
    daemon.later(20).await;

    // The client leaves while the bot is being asked.
    let client = open(address, &path("alpha", "PackBot")).await;
    daemon.servers[0].expect(SEND).await;
    drop(client);
    daemon.withdrawn().await;
    let busy = get(address, &path("alpha", "PackBot")).await;
    assert_eq!(busy.status, 409);
    daemon.later(30).await;

    // Eight at once: three, three and two.
    let mut running = Vec::new();
    for (network, bot) in (0..NETWORKS.len())
        .flat_map(|network| ["a", "b", "c"].map(|bot| (network, bot)))
        .take(8)
    {
        running.push(ask(address, path(NETWORKS[network], bot)));
        let line = format!("PRIVMSG {bot} :XDCC SEND #12");
        daemon.servers[network].expect(&line).await;
    }
    let ninth = get(address, &path("gamma", "c")).await;
    assert_eq!(ninth.status, 503);
    assert_eq!(ninth.body, r#"{"error":"too_many_downloads","max":8}"#);
    let search = get(address, "/api/packs?q=made").await;
    assert_eq!(search.status, 200);
    assert!(running.iter().all(|asked| !asked.is_finished()));
}

#[tokio::test]
async fn slows_the_bot_down_for_a_reader_that_stops() {
    const SIZE: usize = 128 * 1024 * 1024;
    const PIECE: usize = 64 * 1024;
    let mut daemon = start("slow", true).await;
    let path = path("alpha", "PackBot");
    let bot = FakeBot::with_small_buffer();
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(8 * 1024).unwrap();
    let mut client = socket.connect(daemon.address).await.unwrap();
    let bearer = format!("Bearer {TOKEN}");
    let request = request("GET", &path, Some(&bearer));
    client.write_all(request.as_bytes()).await.unwrap();
    daemon.offered(&bot.offer_line(SIZE)).await;
    let mut stream = bot.accept().await;
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = sent.clone();
    let (written, hash) = oneshot::channel();
    let sending = tokio::spawn(async move {
        let piece = file(PIECE);
        let mut hash = Context::new(&SHA256);
        for _ in 0..SIZE / PIECE {
            stream.write_all(&piece).await.unwrap();
            hash.update(&piece);
            counter.fetch_add(PIECE, Ordering::Relaxed);
        }
        written.send(hash.finish().as_ref().to_vec()).unwrap();
        finish(stream).await;
    });
    assert_eq!(head(&mut client, &path).await.status, 200);

    // Nothing moves any more, long before the end.
    let (mut before, mut still) = (0, 0);
    while still < YIELDS {
        yield_now().await;
        let now = sent.load(Ordering::Relaxed);
        still = if now == before { still + 1 } else { 0 };
        before = now;
    }
    assert!(before < SIZE / 4, "{before}");

    // A reader that only pauses has not left. Together, less than the idle limit.
    daemon.later(50).await;
    daemon.later(50).await;
    let busy = get(daemon.address, &path).await;
    assert_eq!(busy.body, r#"{"error":"bot_busy"}"#);

    let mut received = Context::new(&SHA256);
    let mut buffer = vec![0; PIECE];
    let mut total = 0;
    while total < SIZE {
        let read = client.read(&mut buffer).await.unwrap();
        assert!(read > 0, "closed after {total}");
        received.update(&buffer[..read]);
        total += read;
    }
    assert_eq!(total, SIZE);
    assert_eq!(received.finish().as_ref(), hash.await.unwrap());
    sending.await.unwrap();
}

#[tokio::test]
async fn stops_at_once_during_a_download() {
    let mut daemon = start("stop", true).await;
    let (client, stream) = daemon.running(SIZE, SIZE / 2).await;
    // Only the connection is timed: what `run` does next takes real time.
    tokio::time::pause();

    daemon.stop.send(true).unwrap();
    for mut server in daemon.servers.drain(..) {
        server.expect("QUIT").await;
    }

    tokio::time::advance(Duration::from_millis(1900)).await;
    for _ in 0..YIELDS {
        yield_now().await;
    }
    assert_open(&client);
    tokio::time::advance(Duration::from_millis(200)).await;
    let mut yields = 0;
    while client
        .try_read(&mut [0])
        .is_err_and(|error| error.kind() == ErrorKind::WouldBlock)
    {
        assert!(yields < YIELDS, "still open past the limit");
        yields += 1;
        yield_now().await;
    }

    tokio::time::resume();
    let run = timeout(REAL_LIMIT, daemon.run).await;
    run.expect("the daemon did not stop").unwrap().unwrap();
    closed(stream).await;
}

/// `path` with the file a client expects.
fn expecting(name: &str, size: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("name", name)
        .append_pair("size", size)
        .finish();
    format!("{}&{query}", path("alpha", "PackBot"))
}

async fn open_ranges(address: SocketAddr, path: &str, ranges: &[&str]) -> TcpStream {
    let bearer = format!("Bearer {TOKEN}");
    let mut request = request("GET", path, Some(&bearer));
    request.truncate(request.len() - 2);
    for range in ranges {
        request += &format!("Range: {range}\r\n");
    }
    request += "\r\n";
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    stream
}

/// The value of `filename*`, decoded.
fn served_name(head: &str) -> String {
    let (_, value) = head.split_once("filename*=UTF-8''").expect(head);
    let value = value.lines().next().unwrap().replace('+', "%2B");
    let mut pairs = form_urlencoded::parse(value.as_bytes());
    pairs.next().unwrap().0.into_owned()
}

impl Daemon {
    /// Expects `RESUME` and accepts `position`.
    async fn resumes(&mut self, bot: &FakeBot, position: usize, accepted: usize) {
        let port = bot.address().port();
        let line = format!("PRIVMSG PackBot :\u{1}DCC RESUME file.ext {port} {position}\u{1}");
        self.servers[0].expect(&line).await;
        let text = format!("\u{1}DCC ACCEPT file.ext {port} {accepted}\u{1}");
        self.says("PRIVMSG", &text).await;
    }

    /// The bot is told to forget, was never connected to, and stays reserved.
    async fn gave_up(&mut self, bot: &FakeBot) {
        self.withdrawn().await;
        // The first connection the bot gets is this one.
        let probe = TcpStream::connect(bot.address()).await.unwrap();
        let accepted = bot.accept().await;
        assert_eq!(accepted.peer_addr().unwrap(), probe.local_addr().unwrap());
        self.later(29).await;
        let busy = get(self.address, &path("alpha", "PackBot")).await;
        assert_eq!(busy.status, 409);
        assert_eq!(busy.body, r#"{"error":"bot_busy"}"#);
        self.later(1).await;
    }

    /// Downloads `from..to` of a file of `SIZE` bytes, then cuts unless that is the end.
    async fn part(&mut self, name: &str, from: usize, to: usize) -> (String, Vec<u8>) {
        let bot = FakeBot::bind().await;
        let (path, ranges) = if from == 0 {
            (path("alpha", "PackBot"), Vec::new())
        } else {
            let size = SIZE.to_string();
            (expecting(name, &size), vec![format!("bytes={from}-")])
        };
        let ranges: Vec<_> = ranges.iter().map(String::as_str).collect();
        let mut client = open_ranges(self.address, &path, &ranges).await;
        let offer = "\"made up \"quoted\" \u{e9}+%.mkv\"";
        self.offered(&bot.offer_line_named(offer, SIZE)).await;
        if from > 0 {
            self.resumes(&bot, from, from).await;
        }
        let mut stream = bot.accept().await;
        stream.write_all(&file(SIZE)[from..to]).await.unwrap();
        // Spares the wait for bytes past the end.
        if to == SIZE {
            stream.shutdown().await.unwrap();
        }

        let answer = head(&mut client, &path).await;
        let mut body = vec![0; to - from];
        client.read_exact(&mut body).await.unwrap();
        finish(stream).await;
        assert!(rest(&mut client).await.is_empty());

        assert!(
            answer
                .head
                .contains(&format!("content-length: {}", SIZE - from))
        );
        if from == 0 {
            assert_eq!(answer.status, 200);
        } else {
            assert_eq!(answer.status, 206);
            let range = format!("content-range: bytes {from}-{}/{SIZE}", SIZE - 1);
            for header in [
                range.as_str(),
                "content-type: application/octet-stream",
                "content-disposition: attachment; filename=\"made up _quoted_ _+%.mkv\"; \
                 filename*=UTF-8''made%20up%20_quoted_%20%C3%A9+%25.mkv",
            ] {
                assert!(answer.head.contains(header), "{}", answer.head);
            }
        }
        (served_name(&answer.head), body)
    }

    /// Stops the daemon and waits until it is gone.
    async fn stopped(self) {
        self.stop.send(true).unwrap();
        drop(self.servers);
        let run = timeout(REAL_LIMIT, self.run).await;
        run.expect("the daemon did not stop").unwrap().unwrap();
    }
}

#[tokio::test]
async fn resumes_a_file_cut_twice_even_after_a_restart() {
    let (first, second) = (SIZE / 3, SIZE / 3 * 2);
    let mut daemon = start("resumed", true).await;
    let (name, mut whole) = daemon.part("", 0, first).await;
    assert_eq!(name, "made up _quoted_ \u{e9}+%.mkv");
    daemon.later(20).await;
    whole.extend(daemon.part(&name, first, second).await.1);
    daemon.stopped().await;

    let mut daemon = start("resumed-again", true).await;
    whole.extend(daemon.part(&name, second, SIZE).await.1);

    assert_eq!(whole.len(), SIZE);
    assert_eq!(sha256(&whole), sha256(&file(SIZE)));
}

#[tokio::test]
async fn sends_the_whole_file_for_any_other_range() {
    const SIZE: usize = 1000;
    let mut daemon = start("ranges", true).await;
    let plain = path("alpha", "PackBot");
    let expected = expecting("made-up.mkv", "1000");
    let cases: [(&str, &[&str]); 11] = [
        (&plain, &["bytes=100-"]),
        (&expected, &[]),
        (&expected, &["bytes=0-"]),
        (&expected, &["bytes=-100"]),
        (&expected, &["bytes=100-200"]),
        (&expected, &["bytes=100-, 300-"]),
        (&expected, &["bytes=100-", "bytes=100-"]),
        (&expected, &["items=100-"]),
        (&expected, &["bytes=ten-"]),
        (&expected, &["bytes=+100-"]),
        (&expected, &["bytes=18446744073709551616-"]),
    ];
    for (path, ranges) in cases {
        let bot = FakeBot::bind().await;
        let mut client = open_ranges(daemon.address, path, ranges).await;
        daemon.offered(&bot.offer_line(SIZE)).await;
        let mut stream = bot.accept().await;
        stream.write_all(&file(SIZE)).await.unwrap();
        stream.shutdown().await.unwrap();

        let answer = head(&mut client, path).await;

        assert_eq!(answer.status, 200, "{ranges:?}");
        assert!(!answer.head.contains("content-range"), "{}", answer.head);
        assert_eq!(rest(&mut client).await, file(SIZE), "{ranges:?}");
        closed(stream).await;
        daemon.later(20).await;
    }
}

#[tokio::test]
async fn refuses_a_bad_resumption_without_asking_the_bot() {
    let mut daemon = start("bad-range", true).await;
    let base = path("alpha", "PackBot");
    let invalid = (400, r#"{"error":"invalid_pack"}"#);
    let refused = |path: String, range: &'static str| {
        let address = daemon.address;
        async move {
            let mut client = open_ranges(address, &path, &[range]).await;
            let mut answer = head(&mut client, &path).await;
            answer.body = String::from_utf8(rest(&mut client).await).unwrap();
            answer
        }
    };
    for query in [
        "name=f",
        "size=5",
        "name=&size=5",
        "name=f&size=",
        "name=f&size=0",
        "name=f&size=five",
        "name=f&size=%2B5",
        "name=f&size=18446744073709551616",
    ] {
        let found = refused(format!("{base}&{query}"), "bytes=1-").await;
        assert_eq!((found.status, found.body.as_str()), invalid, "{query}");
    }
    let found = refused(expecting("f", "5"), "bytes=6-").await;
    assert_eq!((found.status, found.body.as_str()), invalid);

    let found = refused(expecting("f", "5"), "bytes=5-").await;
    assert_eq!(found.status, 416);
    assert_eq!(found.body, r#"{"error":"invalid_range"}"#);
    assert!(
        found.head.contains("content-range: bytes */5\r\n"),
        "{}",
        found.head
    );

    let anonymous = request("GET", &expecting("f", "5"), None);
    let anonymous = anonymous.replacen("\r\n\r\n", "\r\nRange: bytes=5-\r\n\r\n", 1);
    let found = send(daemon.address, anonymous.as_bytes()).await;
    assert!(found.starts_with("HTTP/1.1 401 "), "{found}");
    daemon.sync().await;
}

#[tokio::test]
async fn refuses_another_file_before_resuming_or_connecting() {
    let mut daemon = start("other-file", true).await;
    for (name, size, ranges) in [
        ("other.mkv", "1000", &["bytes=100-"][..]),
        ("made-up.mkv", "1001", &["bytes=100-"][..]),
        ("made-up.mkv", "999", &[][..]),
    ] {
        let bot = FakeBot::bind().await;
        let path = expecting(name, size);
        let mut client = open_ranges(daemon.address, &path, ranges).await;
        daemon.offered(&bot.offer_line(1000)).await;

        let answer = head(&mut client, &path).await;

        assert_eq!(answer.status, 409);
        assert_eq!(rest(&mut client).await, br#"{"error":"other_file"}"#);
        daemon.gave_up(&bot).await;
    }
}

#[tokio::test]
async fn sends_no_byte_when_the_bot_does_not_resume() {
    let mut daemon = start("not-resumed", true).await;
    // So that the pace does not delay the withdrawal.
    daemon.later(20).await;
    let bot = FakeBot::bind().await;
    let path = expecting("made-up.mkv", "1000");
    let mut client = open_ranges(daemon.address, &path, &["bytes=100-"]).await;
    daemon.offered(&bot.offer_line(1000)).await;
    daemon.resumes(&bot, 100, 0).await;

    let answer = head(&mut client, &path).await;

    assert_eq!(answer.status, 502);
    assert_eq!(rest(&mut client).await, br#"{"error":"not_resumed"}"#);
    daemon.gave_up(&bot).await;
}

#[derive(Debug, Clone, Copy)]
enum Leave {
    Close,
    Reset,
    /// Stops sending, and could still read.
    HalfClose,
}

#[tokio::test]
async fn hangs_up_on_a_silent_bot_as_soon_as_its_client_leaves() {
    let mut daemon = start("leaves", true).await;
    let path = path("alpha", "PackBot");

    for leave in [Leave::Close, Leave::Reset, Leave::HalfClose] {
        for from in [0, 100] {
            // So that the pace delays nothing once the client has left.
            daemon.later(20).await;
            let (mut client, silent) = if from == 0 {
                daemon.running(SIZE, SIZE / 2).await
            } else {
                daemon.resumed(from, SIZE / 2).await
            };
            // The bot is held until the client leaves.
            let busy = get(daemon.address, &path).await;
            assert_eq!(busy.body, r#"{"error":"bot_busy"}"#);
            let half_closed = match leave {
                Leave::Close => {
                    drop(client);
                    None
                }
                Leave::Reset => {
                    client.set_zero_linger().unwrap();
                    drop(client);
                    None
                }
                Leave::HalfClose => {
                    client.shutdown().await.unwrap();
                    Some(client)
                }
            };

            let served_again = async {
                closed(silent).await;
                let bot = FakeBot::bind().await;
                let mut client = open(daemon.address, &path).await;
                daemon.offered(&bot.offer_line(4)).await;
                let mut stream = bot.accept().await;
                stream.write_all(b"made").await.unwrap();
                stream.shutdown().await.unwrap();
                assert_eq!(head(&mut client, &path).await.status, 200);
                assert_eq!(rest(&mut client).await, b"made");
                closed(stream).await;
            };
            let in_time = timeout(Duration::from_secs(5), served_again).await;

            assert!(in_time.is_ok(), "{leave:?} from {from}: still busy");
            drop(half_closed);
        }
    }
}
