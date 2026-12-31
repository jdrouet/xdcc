//! The connection to one network.

use std::future::Future;
use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout};

use crate::config::{Network, Secret};
use crate::irc::{Line, LineReader, Message};

const CONNECT_LIMIT: Duration = Duration::from_secs(30);
const REGISTRATION_LIMIT: Duration = Duration::from_secs(60);
const WRITE_LIMIT: Duration = Duration::from_secs(10);
const QUIT_LIMIT: Duration = Duration::from_secs(2);
// Servers disconnect clients that send too much at once.
const JOIN_BURST: usize = 4;
const JOIN_INTERVAL: Duration = Duration::from_secs(2);

/// Connects, registers and joins the channels, until the connection ends or `stop`
/// becomes true or loses its sender.
pub async fn stay_connected<S, F, Fut>(
    network: Network,
    connect: F,
    mut stop: watch::Receiver<bool>,
) where
    F: Fn() -> Fut,
    Fut: Future<Output = io::Result<S>>,
    S: AsyncRead + AsyncWrite + Unpin,
{
    if let Err(error) = session(&network, connect, &mut stop).await {
        let reason = redact(&network, &error.to_string());
        tracing::warn!(network = %network.name, ?reason, "disconnected");
    }
}

async fn session<S, F, Fut>(
    network: &Network,
    connect: F,
    stop: &mut watch::Receiver<bool>,
) -> io::Result<()>
where
    F: Fn() -> Fut,
    Fut: Future<Output = io::Result<S>>,
    S: AsyncRead + AsyncWrite + Unpin,
{
    let stream = tokio::select! {
        biased;
        () = stopped(stop) => return Ok(()),
        stream = timeout(CONNECT_LIMIT, connect()) => {
            stream.map_err(|_| timed_out("connection timed out"))??
        }
    };
    let (reader, writer) = tokio::io::split(stream);
    let mut session = Session {
        network,
        lines: LineReader::new(reader),
        writer,
    };
    session.run(stop).await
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
    async fn run(&mut self, stop: &mut watch::Receiver<bool>) -> io::Result<()> {
        self.register().await?;
        let deadline = Instant::now() + REGISTRATION_LIMIT;
        let mut registered = false;
        let mut channels = self.network.channels.iter();
        let mut next_join = Instant::now();
        loop {
            tokio::select! {
                () = stopped(stop) => {
                    // The server may be gone already: nothing to report.
                    let _ = timeout(QUIT_LIMIT, self.quit()).await;
                    return Ok(());
                }
                line = self.lines.next() => {
                    let line = line?.ok_or_else(|| {
                        io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed")
                    })?;
                    let Some(message) = Message::parse(&line) else {
                        continue;
                    };
                    match message.command.as_str() {
                        "PING" => self.pong(&message).await?,
                        "001" if !registered => {
                            registered = true;
                            for channel in channels.by_ref().take(JOIN_BURST) {
                                self.join(channel.name.as_str(), channel.key.as_ref()).await?;
                            }
                            next_join = Instant::now() + JOIN_INTERVAL;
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
                () = sleep_until(deadline), if !registered => {
                    return Err(timed_out("registration timed out"));
                }
                () = sleep_until(next_join), if registered && channels.len() > 0 => {
                    if let Some(channel) = channels.next() {
                        self.join(channel.name.as_str(), channel.key.as_ref()).await?;
                    }
                    next_join += JOIN_INTERVAL;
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
