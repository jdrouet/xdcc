//! The connection to one network.

use std::future::Future;
use std::io;
use std::time::{Duration, SystemTime};

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::announcement::Announcement;
use crate::config::{Account, Channel, Network, Secret};
use crate::index::Pack;
use crate::irc::{CaseMapping, Line, LineReader, Message, same_name};
use crate::login::{self, Login, LoginRefused};
use crate::not_stored;
use crate::request::{Inbox, Requests};

const CONNECT_LIMIT: Duration = Duration::from_secs(30);
const REGISTRATION_LIMIT: Duration = Duration::from_secs(60);
const WRITE_LIMIT: Duration = Duration::from_secs(10);
const QUIT_LIMIT: Duration = Duration::from_secs(2);
const SILENCE_LIMIT: Duration = Duration::from_secs(60);
const PING_LIMIT: Duration = Duration::from_secs(30);
const RECONNECT_FIRST: Duration = Duration::from_secs(10);
const RECONNECT_MAX: Duration = Duration::from_secs(10 * 60);
// A shorter session does not count as a success.
const STABLE_AFTER: Duration = Duration::from_secs(10 * 60);
// Servers disconnect clients that send too much at once.
const JOIN_BURST: u32 = 4;
const JOIN_INTERVAL: Duration = Duration::from_secs(2);
const JOIN_LIMIT: Duration = Duration::from_secs(60);
const REJOIN_FIRST: Duration = Duration::from_secs(30);
const REJOIN_MAX: Duration = Duration::from_secs(60 * 60);
const NICKNAME_FALLBACKS: u8 = 9;

/// Connects, registers and joins the channels, and does it again whenever the connection
/// ends, until `stop` becomes true or loses its sender. Announced packs go to `packs`, and
/// packs are asked for through `requests`.
pub async fn stay_connected<S, F, Fut>(
    network: Network,
    packs: mpsc::Sender<Pack>,
    mut inbox: Inbox,
    connect: F,
    mut stop: watch::Receiver<bool>,
) where
    F: Fn() -> Fut,
    Fut: Future<Output = io::Result<S>>,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut backoff = Backoff::new(RECONNECT_FIRST, RECONNECT_MAX);
    let mut requests = Requests::new(&network);
    loop {
        let mut registered = None;
        // `connect` is called here: borrowing it across the session would require `Sync`.
        let connecting = connect();
        let ended = session(
            &network,
            &packs,
            &mut requests,
            &mut inbox,
            connecting,
            &mut stop,
            &mut registered,
        )
        .await;
        let Err(error) = ended else { return };
        requests.disconnected();
        if registered.is_some_and(|since: Instant| since.elapsed() >= STABLE_AFTER) {
            backoff.reset();
        }
        let refused = error.get_ref().is_some_and(|e| e.is::<LoginRefused>());
        let delay = if refused {
            RECONNECT_MAX
        } else {
            backoff.next_delay()
        };
        let reason = redact(&network, &error.to_string());
        tracing::warn!(network = %network.name, ?reason, ?delay, "disconnected");
        tokio::select! {
            () = stopped(&mut stop) => return,
            () = sleep(delay) => {}
            never = requests.offline(&mut inbox) => match never {},
        }
    }
}

/// A delay that doubles after each failure, up to a maximum.
struct Backoff {
    first: Duration,
    max: Duration,
    failures: u32,
}

impl Backoff {
    fn new(first: Duration, max: Duration) -> Self {
        Self {
            first,
            max,
            failures: 0,
        }
    }

    fn next_delay(&mut self) -> Duration {
        let factor = 1_u32.checked_shl(self.failures).unwrap_or(u32::MAX);
        self.failures = self.failures.saturating_add(1);
        self.first.saturating_mul(factor).min(self.max)
    }

    fn reset(&mut self) {
        self.failures = 0;
    }
}

/// One connection. Returns `Ok` only when stopped.
async fn session<S>(
    network: &Network,
    packs: &mpsc::Sender<Pack>,
    requests: &mut Requests<'_>,
    inbox: &mut Inbox,
    connecting: impl Future<Output = io::Result<S>>,
    stop: &mut watch::Receiver<bool>,
    registered: &mut Option<Instant>,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let stream = tokio::select! {
        biased;
        () = stopped(stop) => return Ok(()),
        stream = timeout(CONNECT_LIMIT, connecting) => {
            stream.map_err(|_| timed_out("connection timed out"))??
        }
        never = requests.offline(inbox) => match never {},
    };
    let (reader, writer) = tokio::io::split(stream);
    let mut session = Session {
        network,
        packs,
        casemapping: CaseMapping::default(),
        lines: LineReader::new(reader),
        writer,
        nickname: network.nickname.clone(),
    };
    session.run(stop, registered, requests, inbox).await
}

// Not inlined: the guard `wait_for` returns would make the session future not `Send`.
pub(crate) async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|&stop| stop).await;
}

struct Session<'a, S> {
    network: &'a Network,
    packs: &'a mpsc::Sender<Pack>,
    /// How the server folds the case of nicknames.
    casemapping: CaseMapping,
    lines: LineReader<ReadHalf<S>>,
    writer: WriteHalf<S>,
    /// The nickname the server knows us by.
    nickname: String,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Session<'_, S> {
    // A write is never cancelled, so `QUIT` cannot follow half a line.
    async fn run(
        &mut self,
        stop: &mut watch::Receiver<bool>,
        registered: &mut Option<Instant>,
        requests: &mut Requests<'_>,
        inbox: &mut Inbox,
    ) -> io::Result<()> {
        self.register().await?;
        // For the welcome at first, then for the next line of the server.
        let mut deadline = Instant::now() + REGISTRATION_LIMIT;
        let mut pinged = false;
        let mut fallbacks = 0;
        // Pending while there is one.
        let mut login = self.network.account.as_ref().map(Login::new);
        let mut channels = Channels::new(&self.network.channels);
        let mut pace = Pace {
            until: Instant::now(),
        };
        loop {
            let allowed = pace.allowed();
            let wake = channels
                .wake(allowed)
                .into_iter()
                .chain(requests.wake(allowed));
            let wake = wake.min();
            let confirm_by = login.as_ref().and_then(Login::deadline);
            // Reading comes last, so that a flooding server cannot starve the rest.
            tokio::select! {
                biased;
                () = stopped(stop) => {
                    // The server may be gone already: nothing to report.
                    let _ = timeout(QUIT_LIMIT, self.quit()).await;
                    return Ok(());
                }
                () = sleep_until(confirm_by.unwrap_or(deadline)), if confirm_by.is_some() => {
                    if let Some(pending) = &login {
                        return Err(pending.expired());
                    }
                }
                () = sleep_until(deadline) => {
                    if registered.is_none() {
                        // NickServ only comes into play once welcomed.
                        let sasl = login.is_some() && self.uses_sasl();
                        return Err(timed_out(if sasl {
                            "SASL login timed out"
                        } else {
                            "registration timed out"
                        }));
                    }
                    if pinged {
                        return Err(timed_out("the server went silent"));
                    }
                    self.send("PING", &["alive"]).await?;
                    pinged = true;
                    deadline = Instant::now() + PING_LIMIT;
                }
                () = sleep_until(wake.unwrap_or(deadline)), if registered.is_some() && login.is_none() && wake.is_some() => {
                    requests.expire(Instant::now());
                    self.ask_due(requests, &mut pace).await?;
                    self.join_due(&mut channels, &mut pace).await?;
                }
                command = inbox.next() => {
                    let ready = registered.is_some() && login.is_none();
                    requests.command(command, ready, self.casemapping);
                    if ready {
                        self.ask_due(requests, &mut pace).await?;
                    }
                }
                line = self.lines.next() => {
                    let line = line?.ok_or_else(|| {
                        io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed")
                    })?;
                    if registered.is_some() {
                        deadline = Instant::now() + SILENCE_LIMIT;
                        pinged = false;
                    }
                    let Some(message) = Message::parse(&line) else {
                        continue;
                    };
                    if let Some(pending) = &mut login {
                        for line in pending.handle(&message)? {
                            self.write(&line).await?;
                        }
                        if pending.done() {
                            tracing::info!(network = %self.network.name, "logged in");
                            login = None;
                        }
                    }
                    match message.command.as_str() {
                        "PING" => self.pong(&message).await?,
                        "001" if registered.is_none() => {
                            *registered = Some(Instant::now());
                            // The server may have shortened it.
                            if let Some(ours) = message.params.first().filter(|n| !n.is_empty()) {
                                self.nickname.clone_from(ours);
                            }
                            let nickname = redact(self.network, &self.nickname);
                            tracing::info!(network = %self.network.name, ?nickname, "registered");
                            deadline = Instant::now() + SILENCE_LIMIT;
                            if login.is_none() {
                                self.join_due(&mut channels, &mut pace).await?;
                            }
                        }
                        // Once registered, 437 is about a channel.
                        "433" | "436" | "437" if registered.is_none() => {
                            if fallbacks == NICKNAME_FALLBACKS {
                                return Err(io::Error::other("every nickname is taken"));
                            }
                            fallbacks += 1;
                            self.try_nickname(fallbacks).await?;
                        }
                        "ERROR" | "432" | "464" | "465" => {
                            let reason = message.params.last().map_or("", String::as_str);
                            return Err(io::Error::other(format!(
                                "{}: {reason}",
                                message.command
                            )));
                        }
                        _ => {
                            self.follow(&message, &mut channels);
                            requests.handle(&message, &self.nickname, self.casemapping);
                            if registered.is_some() && login.is_none() {
                                self.ask_due(requests, &mut pace).await?;
                            }
                        }
                    }
                }
            }
        }
    }

    fn uses_sasl(&self) -> bool {
        let account = self.network.account.as_ref();
        account.is_some_and(|account| account.nickserv.is_none())
    }

    /// Sends what the requests have to say, as far as the pace allows.
    async fn ask_due(&mut self, requests: &mut Requests<'_>, pace: &mut Pace) -> io::Result<()> {
        let now = Instant::now();
        while pace.allowed() <= now {
            let Some(line) = requests.next_line() else {
                break;
            };
            self.write(&line).await?;
            pace.spend(now);
        }
        Ok(())
    }

    async fn join_due(&mut self, channels: &mut Channels<'_>, pace: &mut Pace) -> io::Result<()> {
        let now = Instant::now();
        for slot in &mut channels.slots {
            if matches!(slot.state, State::Asked(deadline) if deadline <= now) {
                slot.lose(self.network, "no answer to JOIN");
            }
        }
        while let Some(channel) = channels.next_join(now, pace) {
            let name = channel.name.as_str();
            match &channel.key {
                Some(key) => self.send("JOIN", &[name, key.expose()]).await?,
                None => self.send("JOIN", &[name]).await?,
            }
        }
        Ok(())
    }

    /// Keeps track of our nickname and of the channels we are in.
    fn follow(&mut self, message: &Message, channels: &mut Channels<'_>) {
        let param = |at: usize| message.params.get(at).map_or("", String::as_str);
        let sender = message.sender().unwrap_or_default();
        let from_us = same_name(sender, &self.nickname);
        match message.command.as_str() {
            "NICK" if from_us && !param(0).is_empty() => self.nickname = param(0).to_owned(),
            "JOIN" if from_us => {
                if let Some(slot) = channels.find(param(0))
                    && !matches!(slot.state, State::Joined(_))
                {
                    slot.state = State::Joined(Instant::now());
                    let channel = &slot.channel.name;
                    tracing::info!(network = %self.network.name, %channel, "joined");
                }
            }
            "KICK" if same_name(param(1), &self.nickname) => {
                if let Some(slot) = channels.find(param(0)) {
                    slot.lose(self.network, &format!("kicked by {sender}: {}", param(2)));
                }
            }
            "PART" if from_us => {
                if let Some(slot) = channels.find(param(0)) {
                    slot.lose(self.network, &format!("removed: {}", param(1)));
                }
            }
            "005" => self.support(message),
            // Private messages and notices never count.
            "PRIVMSG" if channels.find(param(0)).is_some() => self.announce(message),
            // An error naming a channel we asked for is a refusal.
            numeric if matches!(numeric.parse(), Ok(400..=599_u16)) => {
                if let Some(slot) = channels.find(param(1))
                    && matches!(slot.state, State::Asked(_))
                {
                    let reason = message.params.last().map_or("", String::as_str);
                    slot.lose(self.network, reason);
                }
            }
            _ => {}
        }
    }

    /// Reads what the server says it supports.
    fn support(&mut self, message: &Message) {
        let mut tokens = message.params.iter().skip(1);
        let Some(name) = tokens.find_map(|token| token.strip_prefix("CASEMAPPING=")) else {
            return;
        };
        self.casemapping = CaseMapping::from_name(name).unwrap_or_else(|| {
            let value = redact(self.network, name);
            tracing::warn!(network = %self.network.name, ?value, "unknown case mapping");
            CaseMapping::Ascii
        });
    }

    /// Queues the pack a channel message announces, if it does.
    fn announce(&self, message: &Message) {
        let Some(bot) = message.prefix.as_deref().and_then(nickname) else {
            return;
        };
        let text = message.params.last();
        let Some(announcement) = text.and_then(|text| Announcement::parse(text)) else {
            return;
        };
        let pack = Pack {
            network: self.network.name.clone(),
            bot: bot.to_owned(),
            bot_key: self.casemapping.fold(bot),
            announcement,
            last_seen: SystemTime::now(),
        };
        // Waiting for room would stall the connection.
        if let Err(error) = self.packs.try_send(pack) {
            let reason = error.to_string();
            not_stored(&error.into_inner(), &reason);
        }
    }

    async fn register(&mut self) -> io::Result<()> {
        let network = self.network;
        let secret = network.password.is_some() || network.account.is_some();
        if secret && network.tls.is_none() {
            tracing::warn!(network = %network.name, "sending the password without TLS");
        }
        if self.uses_sasl() {
            // Holds the welcome back until `CAP END`.
            self.send("CAP", &["LS", "302"]).await?;
        }
        if let Some(password) = &network.password {
            self.send("PASS", &[password.expose()]).await?;
        }
        let nickname = network.nickname.as_str();
        self.send("NICK", &[nickname]).await?;
        let mut user = nickname.to_owned();
        user.retain(|c| c.is_ascii_alphanumeric());
        if user.is_empty() {
            user.push_str("user");
        }
        self.send("USER", &[&user, "0", "*", nickname]).await
    }

    // 9 characters is the longest nickname every server accepts.
    async fn try_nickname(&mut self, attempt: u8) -> io::Result<()> {
        let start: String = self.network.nickname.chars().take(8).collect();
        let nickname = format!("{start}{attempt}");
        self.nickname.clone_from(&nickname);
        tracing::info!(network = %self.network.name, %nickname, "nickname taken, trying another");
        self.send("NICK", &[&nickname]).await
    }

    async fn pong(&mut self, ping: &Message) -> io::Result<()> {
        // A token that cannot be sent back is ignored.
        match ping.params.first().map(|token| Line::new("PONG", &[token])) {
            Some(Ok(line)) => self.write(&line).await,
            _ => Ok(()),
        }
    }

    async fn quit(&mut self) -> io::Result<()> {
        self.send("QUIT", &[]).await?;
        while self.lines.next().await?.is_some() {}
        Ok(())
    }

    async fn send(&mut self, command: &str, params: &[&str]) -> io::Result<()> {
        let line = Line::new(command, params).map_err(io::Error::other)?;
        self.write(&line).await
    }

    async fn write(&mut self, line: &Line) -> io::Result<()> {
        let write = async {
            self.writer.write_all(line.as_bytes()).await?;
            self.writer.flush().await
        };
        timeout(WRITE_LIMIT, write)
            .await
            .map_err(|_| timed_out("write timed out"))?
    }
}

enum State {
    Waiting(Instant),
    /// `JOIN` sent, with the deadline for the answer.
    Asked(Instant),
    Joined(Instant),
}

struct Slot<'a> {
    channel: &'a Channel,
    state: State,
    backoff: Backoff,
}

impl Slot<'_> {
    fn lose(&mut self, network: &Network, reason: &str) {
        match self.state {
            // Already going to try again: repeating the refusal changes nothing.
            State::Waiting(_) => return,
            State::Joined(since) if since.elapsed() >= STABLE_AFTER => self.backoff.reset(),
            State::Joined(_) | State::Asked(_) => {}
        }
        let delay = self.backoff.next_delay();
        self.state = State::Waiting(Instant::now() + delay);
        let reason = redact(network, reason);
        tracing::warn!(
            network = %network.name,
            channel = %self.channel.name,
            ?reason,
            ?delay,
            "not in the channel"
        );
    }
}

/// The pacing of what we send unprompted.
struct Pace {
    /// Each paced line pushes this one interval further.
    until: Instant,
}

impl Pace {
    /// The earliest time the pacing allows another line.
    fn allowed(&self) -> Instant {
        let ahead = JOIN_INTERVAL * (JOIN_BURST - 1);
        self.until.checked_sub(ahead).unwrap_or(self.until)
    }

    fn spend(&mut self, now: Instant) {
        self.until = self.until.max(now) + JOIN_INTERVAL;
    }
}

struct Channels<'a> {
    slots: Vec<Slot<'a>>,
}

impl<'a> Channels<'a> {
    fn new(channels: &'a [Channel]) -> Self {
        let now = Instant::now();
        let slot = |channel| Slot {
            channel,
            state: State::Waiting(now),
            backoff: Backoff::new(REJOIN_FIRST, REJOIN_MAX),
        };
        Self {
            slots: channels.iter().map(slot).collect(),
        }
    }

    /// When there is something to do next.
    fn wake(&self, allowed: Instant) -> Option<Instant> {
        let due = |slot: &Slot| match slot.state {
            State::Waiting(until) => Some(until.max(allowed)),
            State::Asked(deadline) => Some(deadline),
            State::Joined(_) => None,
        };
        self.slots.iter().filter_map(due).min()
    }

    /// The channel to ask for now, the longest waiting first.
    fn next_join(&mut self, now: Instant, pace: &mut Pace) -> Option<&'a Channel> {
        if pace.allowed() > now {
            return None;
        }
        let (_, slot) = self
            .slots
            .iter_mut()
            .filter_map(|slot| match slot.state {
                State::Waiting(until) if until <= now => Some((until, slot)),
                _ => None,
            })
            .min_by_key(|(until, _)| *until)?;
        slot.state = State::Asked(now + JOIN_LIMIT);
        pace.spend(now);
        Some(slot.channel)
    }

    fn find(&mut self, name: &str) -> Option<&mut Slot<'a>> {
        self.slots
            .iter_mut()
            .find(|slot| same_name(&slot.channel.name, name))
    }
}

/// The nickname of a full `nick!user@host` prefix.
pub(crate) fn nickname(prefix: &str) -> Option<&str> {
    let (nick, rest) = prefix.split_once('!')?;
    let (user, host) = rest.split_once('@')?;
    let empty = nick.is_empty() || user.is_empty() || host.is_empty();
    let odd = nick.contains(|c: char| c.is_control() || c.is_whitespace());
    (!empty && !odd).then_some(nick)
}

fn timed_out(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what)
}

// A server may echo a secret back.
pub(crate) fn redact(network: &Network, text: &str) -> String {
    let keys = network.channels.iter().filter_map(|c| c.key.as_ref());
    let account = network.account.as_ref();
    let payload = account.map(Account::sasl_plain);
    let mut secrets: Vec<_> = network
        .password
        .iter()
        .chain(keys)
        .chain(account.map(|account| &account.password))
        .chain(&payload)
        .map(Secret::expose)
        .collect();
    if let Some(payload) = &payload {
        secrets.extend(login::chunks(payload.expose()));
    }
    // Longest first, so that a secret containing another is replaced whole.
    secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    secrets.iter().fold(text.to_owned(), |text, secret| {
        text.replace(secret, "<redacted>")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_stays_at_its_maximum_however_many_failures() {
        let mut backoff = Backoff::new(RECONNECT_FIRST, RECONNECT_MAX);
        backoff.failures = u32::MAX - 1;

        assert_eq!(backoff.next_delay(), RECONNECT_MAX);
        assert_eq!(backoff.next_delay(), RECONNECT_MAX);
        backoff.failures = 31;
        assert_eq!(backoff.next_delay(), RECONNECT_MAX);
    }
}
