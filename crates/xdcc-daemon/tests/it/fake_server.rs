//! The server side of a connection, driven line by line.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use xdcc_daemon::irc::LineReader;

const VIRTUAL_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);
pub const REAL_LIMIT: Duration = Duration::from_secs(10);

pub struct FakeServer<S> {
    lines: LineReader<ReadHalf<S>>,
    writer: WriteHalf<S>,
    limit: Duration,
}

/// Accepts a connection on a real socket.
pub async fn accept(listener: &TcpListener) -> TcpStream {
    let accepted = timeout(REAL_LIMIT, listener.accept()).await;
    accepted.expect("no connection").unwrap().0
}

impl<S: AsyncRead + AsyncWrite + Unpin> FakeServer<S> {
    pub fn new(stream: S) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self {
            lines: LineReader::new(reader),
            writer,
            limit: VIRTUAL_LIMIT,
        }
    }

    /// For a test on a real clock.
    pub fn real_time(stream: S) -> Self {
        Self {
            limit: REAL_LIMIT,
            ..Self::new(stream)
        }
    }

    /// The next line of the client, or `None` once it closed the connection.
    async fn next(&mut self) -> Option<String> {
        let line = timeout(self.limit, self.lines.next())
            .await
            .expect("nothing from the client")
            .unwrap();
        line.map(|line| String::from_utf8(line).unwrap())
    }

    pub async fn expect(&mut self, line: &str) {
        assert_eq!(self.next().await.as_deref(), Some(line));
    }

    pub async fn expect_close(&mut self) {
        assert_eq!(self.next().await, None);
    }

    pub async fn send(&mut self, line: impl AsRef<[u8]>) {
        self.writer.write_all(line.as_ref()).await.unwrap();
        self.writer.write_all(b"\r\n").await.unwrap();
    }

    pub async fn welcome(&mut self, nickname: &str) {
        self.send(format!(":irc.example 001 {nickname} :Welcome"))
            .await;
    }
}
