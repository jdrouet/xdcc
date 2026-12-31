//! The connection to one network.

use std::future::Future;
use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::config::{Network, Secret};
use crate::irc::{Line, LineReader, Message};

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
const JOIN_BURST: usize = 4;
const JOIN_INTERVAL: Duration = Duration::from_secs(2);
const NICKNAME_FALLBACKS: u8 = 9;

/// Connects, registers and joins the channels, and does it again whenever the connection
/// ends, until `stop` becomes true or loses its sender.
pub async fn stay_connected<S, F, Fut>(
    network: Network,
    connect: F,
    mut stop: watch::Receiver<bool>,
) where
    F: Fn() -> Fut,
    Fut: Future<Output = io::Result<S>>,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut backoff = Backoff::new(RECONNECT_FIRST, RECONNECT_MAX);
    loop {
        let mut registered = None;
        // `connect` is called here: borrowing it across the session would require `Sync`.
        let ended = session(&network, connect(), &mut stop, &mut registered).await;
        let Err(error) = ended else { return };
        if registered.is_some_and(|since: Instant| since.elapsed() >= STABLE_AFTER) {
            backoff.reset();
        }
        let delay = backoff.next_delay();
        let reason = redact(&network, &error.to_string());
        tracing::warn!(network = %network.name, ?reason, ?delay, "disconnected");
        tokio::select! {
            () = stopped(&mut stop) => return,
            () = sleep(delay) => {}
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
    };
    let (reader, writer) = tokio::io::split(stream);
    let mut session = Session {
        network,
        lines: LineReader::new(reader),
        writer,
    };
    session.run(stop, registered).await
}

// Not inlined: the guard `wait_for` returns would make the session future not `Send`.
pub(crate) async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|&stop| stop).await;
}

struct Session<'a, S> {
    network: &'a Network,
    lines: LineReader<ReadHalf<S>>,
    writer: WriteHalf<S>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Session<'_, S> {
    // A write is never cancelled, so `QUIT` cannot follow half a line.
    async fn run(
        &mut self,
        stop: &mut watch::Receiver<bool>,
        registered: &mut Option<Instant>,
    ) -> io::Result<()> {
        self.register().await?;
        // For the welcome at first, then for the next line of the server.
        let mut deadline = Instant::now() + REGISTRATION_LIMIT;
        let mut pinged = false;
        let mut fallbacks = 0;
        let mut channels = self.network.channels.iter();
        let mut next_join = Instant::now();
        loop {
            // Reading comes last, so that a flooding server cannot starve the rest.
            tokio::select! {
                biased;
                () = stopped(stop) => {
                    // The server may be gone already: nothing to report.
                    let _ = timeout(QUIT_LIMIT, self.quit()).await;
                    return Ok(());
                }
                () = sleep_until(deadline) => {
                    if registered.is_none() {
                        return Err(timed_out("registration timed out"));
                    }
                    if pinged {
                        return Err(timed_out("the server went silent"));
                    }
                    self.send("PING", &["alive"]).await?;
                    pinged = true;
                    deadline = Instant::now() + PING_LIMIT;
                }
                () = sleep_until(next_join), if registered.is_some() && channels.len() > 0 => {
                    if let Some(channel) = channels.next() {
                        self.join(channel.name.as_str(), channel.key.as_ref()).await?;
                    }
                    next_join += JOIN_INTERVAL;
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
                    match message.command.as_str() {
                        "PING" => self.pong(&message).await?,
                        "001" if registered.is_none() => {
                            *registered = Some(Instant::now());
                            let ours = message.params.first().map_or("", String::as_str);
                            let nickname = redact(self.network, ours);
                            tracing::info!(network = %self.network.name, ?nickname, "registered");
                            deadline = Instant::now() + SILENCE_LIMIT;
                            for channel in channels.by_ref().take(JOIN_BURST) {
                                self.join(channel.name.as_str(), channel.key.as_ref()).await?;
                            }
                            next_join = Instant::now() + JOIN_INTERVAL;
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
                        _ => {}
                    }
                }
            }
        }
    }

    async fn register(&mut self) -> io::Result<()> {
        let network = self.network;
        if let Some(password) = &network.password {
            if network.tls.is_none() {
                tracing::warn!(network = %network.name, "sending the password without TLS");
            }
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
        tracing::info!(network = %self.network.name, %nickname, "nickname taken, trying another");
        self.send("NICK", &[&nickname]).await
    }

    async fn join(&mut self, channel: &str, key: Option<&Secret>) -> io::Result<()> {
        match key {
            Some(key) => self.send("JOIN", &[channel, key.expose()]).await,
            None => self.send("JOIN", &[channel]).await,
        }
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

fn timed_out(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what)
}

// A server may echo a secret back.
fn redact(network: &Network, text: &str) -> String {
    let keys = network.channels.iter().filter_map(|c| c.key.as_ref());
    let mut secrets: Vec<_> = network
        .password
        .iter()
        .chain(keys)
        .map(Secret::expose)
        .collect();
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
