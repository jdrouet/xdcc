use std::fs;
use std::future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::DuplexStream;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, yield_now};
use tokio::time::Instant;
use xdcc_daemon::announcement::{Announcement, PackNumber};
use xdcc_daemon::config::Config;
use xdcc_daemon::network::stay_connected;
use xdcc_daemon::offer::{Offer, OfferError};
use xdcc_daemon::request::{self, Request, RequestError, Requester};

use crate::fake_server::FakeServer;
use crate::network::{
    Connections, expect_after, join, listen, one_channel, pass, register, say, sync,
};
use crate::temp_dir;

const SEND: &str = "PRIVMSG PackBot :XDCC SEND #12";
const REMOVE: &str = "PRIVMSG PackBot :XDCC REMOVE 12";
const CANCEL: &str = "PRIVMSG PackBot :XDCC CANCEL";

type Asked = JoinHandle<Result<(Offer, Request), RequestError>>;
/// Owns the request, so that aborting it drops both.
type Resumed = JoinHandle<(Result<(), RequestError>, Request)>;

struct Daemon {
    server: FakeServer<DuplexStream>,
    connections: Connections,
    _stop: watch::Sender<bool>,
    _task: JoinHandle<()>,
}

/// A daemon that joined its only channel.
async fn joined(test: &str) -> Daemon {
    let (mut connections, stop, task) = listen(one_channel(test), 64 * 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one").await;
    server.send(":finder!f@host.example JOIN #one").await;
    Daemon {
        server,
        connections,
        _stop: stop,
        _task: task,
    }
}

fn number(number: u32) -> PackNumber {
    let text = format!("#{number} 0x [1M] made-up.mkv");
    Announcement::parse(&text).unwrap().number
}

fn spawn_ask(requester: &Arc<Requester>, bot: &str) -> Asked {
    let requester = requester.clone();
    let bot = bot.to_owned();
    tokio::spawn(async move { requester.ask(&bot, number(12)).await })
}

impl Daemon {
    fn ask(&self, bot: &str) -> Asked {
        spawn_ask(&self.connections.requester, bot)
    }

    /// Asks `PackBot` and waits until the request is sent.
    async fn asked(&mut self) -> Asked {
        let asked = self.ask("PackBot");
        self.server.expect(SEND).await;
        asked
    }

    async fn offer(&mut self, bot: &str, size: u64) {
        say(&mut self.server, bot, "finder", &dcc(size)).await;
    }

    async fn says(&mut self, bot: &str, text: &str) {
        self.server
            .send(format!(":{bot}!p@host.example NOTICE finder :{text}"))
            .await;
    }

    async fn withdrawn(&mut self) {
        self.server.expect(REMOVE).await;
        self.server.expect(CANCEL).await;
    }
}

fn dcc(size: u64) -> String {
    format!("\u{1}DCC SEND made-up.mkv 203.0.114.10 5000 {size}\u{1}")
}

async fn offered(asked: Asked) -> (Offer, Request) {
    asked.await.unwrap().unwrap()
}

async fn error(asked: Asked) -> RequestError {
    asked.await.unwrap().unwrap_err()
}

async fn cancel(asked: Asked) {
    asked.abort();
    assert!(asked.await.unwrap_err().is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn asks_for_a_pack_and_returns_the_offer() {
    let mut daemon = joined("request-offer").await;
    let asked = daemon.asked().await;

    daemon.offer("PackBot", 7).await;
    let (offer, request) = offered(asked).await;

    assert_eq!(offer, Offer::parse(&dcc(7), false).unwrap().unwrap());
    // Never connected: the bot is told.
    drop(request);
    daemon.withdrawn().await;
}

#[tokio::test(start_paused = true)]
async fn a_connected_transfer_ends_without_a_word() {
    let mut daemon = joined("request-connected").await;
    let asked = daemon.asked().await;
    daemon.offer("PackBot", 7).await;
    let (_, mut request) = offered(asked).await;
    let busy = daemon.ask("packbot");
    assert_eq!(error(busy).await, RequestError::BotBusy);

    request.connected();
    drop(request);

    sync(&mut daemon.server).await;
    // The bot is free at once.
    daemon.asked().await;
}

#[tokio::test(start_paused = true)]
async fn accepts_only_the_offer_it_waits_for() {
    let mut daemon = joined("request-ignored").await;
    daemon.offer("PackBot", 1).await;
    sync(&mut daemon.server).await;
    let asked = daemon.asked().await;

    daemon.offer("OtherBot", 2).await;
    say(&mut daemon.server, "PackBot", "#one", &dcc(3)).await;
    say(&mut daemon.server, "PackBot", "someone", &dcc(4)).await;
    daemon.says("PackBot", &dcc(5)).await;
    daemon
        .server
        .send(format!(":PackBot PRIVMSG finder :{}", dcc(6)))
        .await;
    daemon.offer("PackBot", 7).await;
    daemon.offer("PackBot", 8).await;

    let (offer, _request) = offered(asked).await;
    assert_eq!(offer.size, 7);
    sync(&mut daemon.server).await;
}

#[tokio::test(start_paused = true)]
async fn folds_the_name_of_the_bot_as_the_server_does() {
    for (mapping, answering, size) in [("rfc1459", "bot{1}", 1), ("ascii", "BOT[1]", 2)] {
        let mut daemon = joined(&format!("request-{mapping}")).await;
        daemon
            .server
            .send(format!(":irc.example 005 finder CASEMAPPING={mapping} :ok"))
            .await;
        sync(&mut daemon.server).await;
        let asked = daemon.ask("Bot[1]");
        daemon.server.expect("PRIVMSG Bot[1] :XDCC SEND #12").await;

        if mapping == "ascii" {
            daemon.offer("bot{1}", 9).await;
        }
        daemon.offer(answering, size).await;

        assert_eq!(offered(asked).await.0.size, size);
    }
}

#[tokio::test(start_paused = true)]
async fn follows_a_bot_that_changes_its_nickname() {
    let mut daemon = joined("request-renamed").await;
    let asked = daemon.asked().await;

    daemon
        .server
        .send(":PackBot!p@host.example NICK :PackBot2")
        .await;
    daemon.offer("PackBot", 1).await;
    daemon.offer("PackBot2", 2).await;

    let (offer, request) = offered(asked).await;
    assert_eq!(offer.size, 2);
    drop(request);
    daemon
        .server
        .expect("PRIVMSG PackBot2 :XDCC REMOVE 12")
        .await;
}

#[tokio::test(start_paused = true)]
async fn reports_a_bot_that_is_gone_or_an_error_naming_it() {
    let mut daemon = joined("request-gone").await;
    let cases = [
        (
            ":PackBot!p@host.example QUIT :bye",
            RequestError::BotOffline,
        ),
        (
            ":irc.example 401 finder packbot :No such nick",
            RequestError::BotOffline,
        ),
        (
            ":irc.example 404 finder PackBot :\u{2}Cannot send\u{f}",
            RequestError::Refused("Cannot send".to_owned()),
        ),
    ];

    for (line, expected) in cases {
        let asked = daemon.asked().await;
        daemon.server.send(line).await;
        assert_eq!(error(asked).await, expected, "{line}");
        // Nothing to withdraw.
        pass(&mut daemon.server, 2).await;
    }
}

#[tokio::test(start_paused = true)]
async fn reads_the_refusals_of_bots() {
    use RequestError::{NoSuchPack, Queued, Refused};
    let refused = |text: &str, withdraw| (text.to_owned(), Refused(text.to_owned()), withdraw);
    let queued = "All Slots Full, Added you to the main queue in position 1";
    let cases = [
        (queued.to_owned(), Queued(queued.to_owned()), true),
        (
            "Invalid Pack Number, Try Again".to_owned(),
            NoSuchPack,
            false,
        ),
        refused("XDCC SEND denied, you must be on a channel", false),
        refused("All Slots Full", false),
        refused("Main queue of size 5 is Full", false),
        refused("You already requested that pack", true),
        refused("You can only have 1 transfer at a time", false),
        refused("Try again later", false),
        refused("Try again tomorrow", false),
        refused("No new connections", false),
        refused("Closing Connection: stalled", false),
        refused("Removed From Queue", false),
    ];

    for (case, (text, expected, withdraw)) in cases.into_iter().enumerate() {
        let mut daemon = joined(&format!("request-refusal-{case}")).await;
        let asked = daemon.asked().await;

        daemon
            .says("PackBot", &format!("\u{3}04,01** \u{2}{text}\u{f}"))
            .await;

        let expected = match expected {
            Queued(text) => Queued(format!("** {text}")),
            Refused(text) => Refused(format!("** {text}")),
            other => other,
        };
        assert_eq!(error(asked).await, expected, "{text}");
        if withdraw {
            daemon.withdrawn().await;
        }
        sync(&mut daemon.server).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_file_name_is_not_a_refusal_and_long_answers_are_cut() {
    let mut daemon = joined("request-sending").await;
    let asked = daemon.asked().await;
    daemon
        .says("PackBot", "** Sending you pack #12 (\"Access.denied.mkv\")")
        .await;
    daemon.offer("PackBot", 7).await;
    assert_eq!(offered(asked).await.0.size, 7);
    daemon.withdrawn().await;

    let asked = daemon.ask("OtherBot");
    daemon
        .server
        .expect("PRIVMSG OtherBot :XDCC SEND #12")
        .await;
    let text = format!("denied {}", "\u{e9}".repeat(150));
    let text = format!("{text}{text}");
    daemon.says("OtherBot", &text).await;

    let cut = text.chars().take(300).collect();
    assert_eq!(error(asked).await, RequestError::Refused(cut));
}

#[tokio::test(start_paused = true)]
async fn gives_up_on_a_silent_bot_after_a_minute() {
    for (case, said) in [None, Some("hold on")].into_iter().enumerate() {
        let mut daemon = joined(&format!("request-silent-{case}")).await;
        let asked = daemon.asked().await;
        let since = Instant::now();
        if let Some(said) = said {
            daemon.says("PackBot", said).await;
        }

        expect_after(&mut daemon.server, REMOVE, 60).await;

        assert_eq!(since.elapsed(), Duration::from_secs(60));
        daemon.server.expect(CANCEL).await;
        let heard = said.map(str::to_owned);
        assert_eq!(error(asked).await, RequestError::Silent(heard));
    }
}

#[tokio::test(start_paused = true)]
async fn withdraws_a_dropped_request_and_reserves_the_bot() {
    let mut daemon = joined("request-dropped").await;
    let asked = daemon.asked().await;

    cancel(asked).await;
    daemon.withdrawn().await;

    pass(&mut daemon.server, 29).await;
    let busy = daemon.ask("PackBot");
    assert_eq!(error(busy).await, RequestError::BotBusy);
    daemon.offer("PackBot", 1).await;
    pass(&mut daemon.server, 1).await;
    let asked = daemon.asked().await;
    daemon.offer("PackBot", 2).await;
    assert_eq!(offered(asked).await.0.size, 2);
}

#[tokio::test(start_paused = true)]
async fn withdraws_after_an_offer_it_cannot_use() {
    let cases = [
        ("f 2130706433 5000 1", OfferError::Address),
        ("f 3405804042 0 1 7", OfferError::Passive),
        ("f 3405804042 22 1", OfferError::Port),
        ("f 3405804042 5000", OfferError::Malformed),
    ];
    for (case, (fields, expected)) in cases.into_iter().enumerate() {
        let mut daemon = joined(&format!("request-unusable-{case}")).await;
        let asked = daemon.asked().await;

        let text = format!("\u{1}DCC SEND {fields}\u{1}");
        say(&mut daemon.server, "PackBot", "finder", &text).await;

        assert_eq!(error(asked).await, RequestError::Offer(expected));
        daemon.withdrawn().await;
        pass(&mut daemon.server, 29).await;
        let busy = daemon.ask("PackBot");
        assert_eq!(error(busy).await, RequestError::BotBusy);
        pass(&mut daemon.server, 1).await;
        daemon.asked().await;
    }
}

#[tokio::test(start_paused = true)]
async fn writes_only_to_a_single_user() {
    let mut daemon = joined("request-names").await;

    for bot in [
        "#one",
        "&one",
        "+one",
        "!one",
        "$*",
        "@one",
        "%one",
        "a,b",
        "a b",
        ":a",
        "",
        "a\r\nQUIT",
    ] {
        let asked = daemon.ask(bot);
        assert_eq!(error(asked).await, RequestError::BotOffline, "{bot:?}");
    }

    sync(&mut daemon.server).await;
}

#[tokio::test(start_paused = true)]
async fn shares_the_pace_with_joins() {
    let mut daemon = joined("request-paced").await;
    let since = Instant::now();
    let _asked: Vec<_> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|bot| daemon.ask(bot))
        .collect();

    for (bot, seconds) in [("a", 0), ("b", 0), ("c", 0), ("d", 2), ("e", 4)] {
        let line = format!("PRIVMSG {bot} :XDCC SEND #12");
        daemon.server.expect(&line).await;
        assert_eq!(since.elapsed(), Duration::from_secs(seconds));
        // Once the burst is over, PING is answered while requests wait.
        if bot >= "c" {
            sync(&mut daemon.server).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn sends_nothing_for_a_request_dropped_while_it_waits() {
    let mut daemon = joined("request-unsent").await;
    for bot in ["a", "b", "c"] {
        let _asked = daemon.ask(bot);
        let line = format!("PRIVMSG {bot} :XDCC SEND #12");
        daemon.server.expect(&line).await;
    }
    let asked = daemon.ask("PackBot");
    yield_now().await;
    sync(&mut daemon.server).await;

    cancel(asked).await;

    pass(&mut daemon.server, 10).await;
    daemon.asked().await;
}

#[tokio::test(start_paused = true)]
async fn the_network_is_down_before_during_and_after_a_connection() {
    let (mut connections, _stop, _task) = listen(one_channel("request-down"), 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    let before = spawn_ask(&connections.requester, "PackBot");
    assert_eq!(error(before).await, RequestError::NetworkDown);

    server.welcome("finder").await;
    server.expect("JOIN #one").await;
    let during = spawn_ask(&connections.requester, "PackBot");
    server.expect(SEND).await;
    drop(server);
    assert_eq!(error(during).await, RequestError::NetworkDown);

    // While waiting to reconnect.
    let since = Instant::now();
    let after = spawn_ask(&connections.requester, "PackBot");
    assert_eq!(error(after).await, RequestError::NetworkDown);
    assert_eq!(since.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn the_network_is_down_while_connecting_and_once_stopped() {
    let (requester, requests) = request::channel();
    let (packs, _queued) = mpsc::channel(1);
    let (stop, stopped) = watch::channel(false);
    let connect = future::pending::<io::Result<DuplexStream>>;
    let network = one_channel("request-connecting");
    let task = tokio::spawn(stay_connected(network, packs, requests, connect, stopped));
    let requester = Arc::new(requester);
    let since = Instant::now();

    let asked = spawn_ask(&requester, "PackBot");
    assert_eq!(error(asked).await, RequestError::NetworkDown);
    assert_eq!(since.elapsed(), Duration::ZERO);

    stop.send(true).unwrap();
    task.await.unwrap();
    let asked = spawn_ask(&requester, "PackBot");
    assert_eq!(error(asked).await, RequestError::NetworkDown);
}

#[tokio::test(start_paused = true)]
async fn a_running_transfer_keeps_its_bot_busy_after_a_reconnect() {
    let mut daemon = joined("request-kept").await;
    let asked = daemon.asked().await;
    daemon.offer("PackBot", 7).await;
    let (_, mut request) = offered(asked).await;
    request.connected();

    drop(daemon.server);
    daemon.server = daemon.connections.accept().await;
    join(&mut daemon.server).await;

    let busy = daemon.ask("PackBot");
    assert_eq!(error(busy).await, RequestError::BotBusy);
    drop(request);
    daemon.asked().await;
}

#[tokio::test(start_paused = true)]
async fn a_request_dropped_while_offline_frees_its_bot() {
    for connected in [true, false] {
        let mut daemon = joined(&format!("request-offline-{connected}")).await;
        let asked = daemon.asked().await;
        daemon.offer("PackBot", 7).await;
        let (_, mut request) = offered(asked).await;
        if connected {
            request.connected();
        }

        drop(daemon.server);
        let down = spawn_ask(&daemon.connections.requester, "OtherBot");
        assert_eq!(error(down).await, RequestError::NetworkDown);
        drop(request);
        daemon.server = daemon.connections.accept().await;
        join(&mut daemon.server).await;

        // Without a transfer, the bot stays reserved for a while.
        if !connected {
            let busy = daemon.ask("PackBot");
            assert_eq!(error(busy).await, RequestError::BotBusy);
            pass(&mut daemon.server, 30).await;
        }
        // Nothing of a withdrawal comes first.
        daemon.asked().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_network_is_down_until_logged_in() {
    let dir = temp_dir("request", "login");
    let password = dir.join("password");
    fs::write(&password, "sesame").unwrap();
    let path = dir.join("xdcc.toml");
    let config = format!(
        "[networks.alpha]\nhost = \"irc.example\"\nnickname = \"finder\"\n\
         [networks.alpha.account]\nname = \"finder\"\npassword_file = {password:?}\n\
         [networks.alpha.account.nickserv]\naddress = \"NickServ@services.example.net\"\n\
         prefix = \"NickServ!NickServ@services.example.net\"\n\
         [[networks.alpha.channels]]\nname = \"#one\"\n"
    );
    fs::write(&path, config).unwrap();
    let network = Config::load(&path).unwrap().networks.remove(0);
    let (mut connections, _stop, _task) = listen(network, 64 * 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    server.welcome("finder").await;
    server
        .expect("PRIVMSG NickServ@services.example.net :IDENTIFY finder sesame")
        .await;

    let early = spawn_ask(&connections.requester, "PackBot");
    assert_eq!(error(early).await, RequestError::NetworkDown);

    server
        .send(":NickServ!NickServ@services.example.net NOTICE finder :You are now identified")
        .await;
    server.expect("JOIN #one").await;
    let _asked = spawn_ask(&connections.requester, "PackBot");
    server.expect(SEND).await;
}

#[tokio::test(start_paused = true)]
async fn gives_up_on_a_request_still_waiting_for_its_turn() {
    let mut daemon = joined("request-queued").await;
    let mut ahead = Vec::new();
    for bot in ["a", "b", "c"] {
        ahead.push(daemon.ask(bot));
        let line = format!("PRIVMSG {bot} :XDCC SEND #12");
        daemon.server.expect(&line).await;
    }
    let queued = daemon.ask("PackBot");
    yield_now().await;
    sync(&mut daemon.server).await;

    // At once, past both its turn and its time limit.
    tokio::time::advance(Duration::from_secs(60)).await;

    assert_eq!(error(queued).await, RequestError::Silent(None));
    daemon.server.expect("PING alive").await;
    for bot in ["a", "b", "c"] {
        for text in ["REMOVE 12", "CANCEL"] {
            let line = format!("PRIVMSG {bot} :XDCC {text}");
            daemon.server.expect(&line).await;
        }
    }
    sync(&mut daemon.server).await;
}

#[tokio::test(start_paused = true)]
async fn a_queued_withdrawal_follows_a_bot_that_changes_its_nickname() {
    let mut daemon = joined("request-withdraw-renamed").await;
    let mut asked = Vec::new();
    for bot in ["a", "b", "c"] {
        asked.push(daemon.ask(bot));
        let line = format!("PRIVMSG {bot} :XDCC SEND #12");
        daemon.server.expect(&line).await;
    }

    cancel(asked.remove(0)).await;
    sync(&mut daemon.server).await;
    daemon.server.send(":a!p@host.example NICK :a2").await;

    daemon.server.expect("PRIVMSG a2 :XDCC REMOVE 12").await;
    daemon.server.expect("PRIVMSG a2 :XDCC CANCEL").await;
}

#[tokio::test(start_paused = true)]
async fn redacts_a_secret_a_bot_repeats() {
    let dir = temp_dir("request", "redacted");
    let key = dir.join("key");
    fs::write(&key, "made-up-sesame").unwrap();
    let path = dir.join("xdcc.toml");
    let config = format!(
        "[networks.alpha]\nhost = \"irc.example\"\nnickname = \"finder\"\n\
         [[networks.alpha.channels]]\nname = \"#one\"\nkey_file = {key:?}\n"
    );
    fs::write(&path, config).unwrap();
    let network = Config::load(&path).unwrap().networks.remove(0);
    let (mut connections, _stop, _task) = listen(network, 64 * 1024);
    let mut server = connections.accept().await;
    register(&mut server).await;
    server.welcome("finder").await;
    server.expect("JOIN #one made-up-sesame").await;
    let asked = spawn_ask(&connections.requester, "PackBot");
    server.expect(SEND).await;

    // Codes inside the key are stripped before it is looked for.
    server
        .send(
            ":PackBot!p@host.example NOTICE finder :denied, not \u{3}04made-up-sesame\u{f} \
             nor made-up-\u{2}ses\u{3}4ame",
        )
        .await;

    let expected = "denied, not <redacted> nor <redacted>".to_owned();
    assert_eq!(error(asked).await, RequestError::Refused(expected));
}

const RESUME: &str = "PRIVMSG PackBot :\u{1}DCC RESUME file.ext 5000 100\u{1}";

fn accept(fields: &str) -> String {
    format!("\u{1}DCC ACCEPT {fields}\u{1}")
}

impl Daemon {
    /// A request `PackBot` answered with an offer.
    async fn offered(&mut self) -> (Offer, Request) {
        let asked = self.asked().await;
        self.offer("PackBot", 1000).await;
        offered(asked).await
    }

    fn resume(&self, (offer, request): (Offer, Request), position: u64) -> Resumed {
        let requester = self.connections.requester.clone();
        tokio::spawn(async move {
            let resumed = requester.resume(&request, &offer, position).await;
            (resumed, request)
        })
    }

    /// Resumes at 100 and waits until `RESUME` is sent.
    async fn resuming(&mut self) -> Resumed {
        let offered = self.offered().await;
        // So that the pace does not delay a withdrawal.
        pass(&mut self.server, 10).await;
        let resumed = self.resume(offered, 100);
        self.server.expect(RESUME).await;
        resumed
    }

    async fn accepts(&mut self, bot: &str, fields: &str) {
        say(&mut self.server, bot, "finder", &accept(fields)).await;
    }

    /// The bot stays reserved for 30 seconds.
    async fn reserved(&mut self) {
        pass(&mut self.server, 29).await;
        let busy = self.ask("PackBot");
        assert_eq!(error(busy).await, RequestError::BotBusy);
        pass(&mut self.server, 1).await;
        self.asked().await;
    }
}

async fn result(resumed: Resumed) -> Result<(), RequestError> {
    resumed.await.unwrap().0
}

#[tokio::test(start_paused = true)]
async fn resumes_once_the_bot_accepts_whatever_the_name() {
    let cases = [
        ("file.ext", 100),
        ("\"a made up file.mkv\"", 100),
        ("another name.mkv", 5 << 30),
    ];
    for (case, (name, position)) in cases.into_iter().enumerate() {
        let mut daemon = joined(&format!("resume-accepted-{case}")).await;
        let offered = daemon.offered().await;
        let resumed = daemon.resume(offered, position);
        let line = format!("PRIVMSG PackBot :\u{1}DCC RESUME file.ext 5000 {position}\u{1}");
        daemon.server.expect(&line).await;

        daemon
            .accepts("PackBot", &format!("{name} 5000 {position}"))
            .await;

        let (resumed, request) = resumed.await.unwrap();
        assert_eq!(resumed, Ok(()));
        // Offered again: busy, and told when given up before the transfer.
        let busy = daemon.ask("PackBot");
        assert_eq!(error(busy).await, RequestError::BotBusy);
        drop(request);
        daemon.withdrawn().await;
    }
}

#[tokio::test(start_paused = true)]
async fn never_sends_the_offered_name_back() {
    let mut daemon = joined("resume-hostile").await;
    let asked = daemon.asked().await;
    let text = "\u{1}DCC SEND \"x 1 1\u{1} QUIT #one\" 203.0.114.10 5000 1000\u{1}";
    say(&mut daemon.server, "PackBot", "finder", text).await;
    let resumed = daemon.resume(offered(asked).await, 100);

    daemon.server.expect(RESUME).await;
    daemon.accepts("PackBot", "file.ext 5000 100").await;

    assert_eq!(result(resumed).await, Ok(()));
    daemon.withdrawn().await;
    sync(&mut daemon.server).await;
}

#[tokio::test(start_paused = true)]
async fn paces_resume_ahead_of_withdrawals_and_ignores_an_early_accept() {
    let mut daemon = joined("resume-paced").await;
    let offered = daemon.offered().await;
    let mut others = Vec::new();
    for bot in ["a", "b"] {
        others.push(daemon.ask(bot));
        let line = format!("PRIVMSG {bot} :XDCC SEND #12");
        daemon.server.expect(&line).await;
    }
    cancel(others.remove(0)).await;
    daemon.accepts("PackBot", "file.ext 5000 100").await;
    sync(&mut daemon.server).await;
    let since = Instant::now();
    let resumed = daemon.resume(offered, 100);
    yield_now().await;
    // Not sent yet, so this agrees to nothing.
    daemon.accepts("PackBot", "file.ext 5000 100").await;
    sync(&mut daemon.server).await;

    daemon.server.expect(RESUME).await;

    assert_eq!(since.elapsed(), Duration::from_secs(2));
    daemon.server.expect("PRIVMSG a :XDCC REMOVE 12").await;
    daemon.server.expect("PRIVMSG a :XDCC CANCEL").await;
    assert!(!resumed.is_finished());
    daemon.accepts("PackBot", "file.ext 5000 100").await;
    assert_eq!(result(resumed).await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn ignores_an_accept_that_is_not_the_one_it_waits_for() {
    let mut daemon = joined("resume-ignored").await;
    let resumed = daemon.resuming().await;
    let text = accept("file.ext 5000 100");

    daemon.accepts("OtherBot", "file.ext 5000 100").await;
    daemon.accepts("PackBot", "file.ext 5001 100").await;
    daemon.accepts("PackBot", "file.ext 5001 999").await;
    daemon.accepts("PackBot", "file.ext 0 5000 100").await;
    daemon.says("PackBot", &text).await;
    say(&mut daemon.server, "PackBot", "#one", &text).await;
    daemon
        .server
        .send(format!(":PackBot PRIVMSG finder :{text}"))
        .await;
    sync(&mut daemon.server).await;
    assert!(!resumed.is_finished());

    daemon.accepts("PackBot", "file.ext 5000 100").await;
    assert_eq!(result(resumed).await, Ok(()));
}

#[tokio::test(start_paused = true)]
async fn gives_up_at_once_on_another_position() {
    let mut daemon = joined("resume-position").await;
    let resumed = daemon.resuming().await;
    let since = Instant::now();

    daemon.accepts("PackBot", "file.ext 5000 99").await;

    let (resumed, request) = resumed.await.unwrap();
    assert_eq!(resumed, Err(RequestError::NotResumed(None)));
    assert_eq!(since.elapsed(), Duration::ZERO);
    daemon.withdrawn().await;
    // Asking again says nothing to the bot.
    let offer = Offer::parse(&dcc(1000), false).unwrap().unwrap();
    let again = daemon.resume((offer, request), 100);
    assert_eq!(result(again).await, Err(RequestError::NotResumed(None)));
    daemon.reserved().await;
}

#[tokio::test(start_paused = true)]
async fn gives_up_on_a_bot_that_does_not_accept_in_20_seconds() {
    for (case, said) in [None, Some("hold on")].into_iter().enumerate() {
        let mut daemon = joined(&format!("resume-silent-{case}")).await;
        let resumed = daemon.resuming().await;
        let since = Instant::now();
        if let Some(said) = said {
            daemon.says("PackBot", said).await;
        }

        expect_after(&mut daemon.server, REMOVE, 20).await;

        assert_eq!(since.elapsed(), Duration::from_secs(20));
        daemon.server.expect(CANCEL).await;
        let heard = said.map(str::to_owned);
        assert_eq!(result(resumed).await, Err(RequestError::NotResumed(heard)));
        daemon.reserved().await;
    }
}

#[tokio::test(start_paused = true)]
async fn counts_the_20_seconds_while_resume_waits_to_be_sent() {
    let mut daemon = joined("resume-queued").await;
    let offered = daemon.offered().await;
    for bot in ["a", "b"] {
        let _asked = daemon.ask(bot);
        let line = format!("PRIVMSG {bot} :XDCC SEND #12");
        daemon.server.expect(&line).await;
    }
    let resumed = daemon.resume(offered, 100);
    yield_now().await;
    sync(&mut daemon.server).await;

    tokio::time::advance(Duration::from_secs(20)).await;

    assert_eq!(result(resumed).await, Err(RequestError::NotResumed(None)));
    // `RESUME` never leaves.
    daemon.withdrawn().await;
    sync(&mut daemon.server).await;
}

#[tokio::test(start_paused = true)]
async fn reports_a_bot_that_is_gone_while_resuming() {
    let mut daemon = joined("resume-gone").await;
    let cases = [
        (
            ":PackBot!p@host.example QUIT :bye",
            RequestError::BotOffline,
        ),
        (
            ":irc.example 401 finder packbot :No such nick",
            RequestError::BotOffline,
        ),
        (
            ":irc.example 404 finder PackBot :Cannot send",
            RequestError::Refused("Cannot send".to_owned()),
        ),
    ];

    for (line, expected) in cases {
        let resumed = daemon.resuming().await;
        daemon.server.send(line).await;
        assert_eq!(result(resumed).await, Err(expected), "{line}");
        pass(&mut daemon.server, 2).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_network_is_down_while_resuming_and_after() {
    let mut daemon = joined("resume-down").await;
    let resumed = daemon.resuming().await;

    drop(daemon.server);
    let (resumed, request) = resumed.await.unwrap();
    assert_eq!(resumed, Err(RequestError::NetworkDown));

    let offer = Offer::parse(&dcc(1000), false).unwrap().unwrap();
    let requester = &daemon.connections.requester;
    let offline = requester.resume(&request, &offer, 100).await;
    assert_eq!(offline, Err(RequestError::NetworkDown));
    drop(request);
    daemon.server = daemon.connections.accept().await;
    join(&mut daemon.server).await;
    // The request was dropped without a transfer.
    let busy = daemon.ask("PackBot");
    assert_eq!(error(busy).await, RequestError::BotBusy);
}

#[tokio::test(start_paused = true)]
async fn withdraws_a_resume_whose_caller_left() {
    let mut daemon = joined("resume-dropped").await;
    let resumed = daemon.resuming().await;

    resumed.abort();
    assert!(resumed.await.unwrap_err().is_cancelled());

    daemon.withdrawn().await;
    daemon.accepts("PackBot", "file.ext 5000 100").await;
    daemon.reserved().await;
}

#[tokio::test(start_paused = true)]
async fn follows_a_bot_that_changes_its_nickname_while_resuming() {
    let mut daemon = joined("resume-renamed").await;
    let resumed = daemon.resuming().await;

    daemon
        .server
        .send(":PackBot!p@host.example NICK :PackBot2")
        .await;
    daemon.accepts("PackBot", "file.ext 5000 99").await;
    daemon.accepts("PackBot2", "file.ext 5000 100").await;

    assert_eq!(result(resumed).await, Ok(()));
    daemon
        .server
        .expect("PRIVMSG PackBot2 :XDCC REMOVE 12")
        .await;
}
