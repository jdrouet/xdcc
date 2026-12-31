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

    /// Expects a line while flooding the client, moving the paused clock along.
    pub async fn expect_while_flooding(&mut self, expected: &str) {
        let writer = &mut self.writer;
        let flood = async {
            while writer.write_all(b"NOTICE finder :spam\r\n").await.is_ok() {
                tokio::time::advance(Duration::from_millis(100)).await;
            }
            std::future::pending::<()>().await;
        };
        let answered = async {
            tokio::select! {
                () = flood => unreachable!("the flood never ends"),
                line = self.lines.next() => line.unwrap(),
            }
        };
        let line = timeout(self.limit, answered)
            .await
            .expect("nothing from the client");
        assert_eq!(line.as_deref(), Some(expected.as_bytes()));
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
