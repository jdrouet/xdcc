//! The server side of a connection, driven line by line.

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::time::timeout;
use xdcc_daemon::irc::LineReader;

const LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

pub struct FakeServer<S> {
    lines: LineReader<ReadHalf<S>>,
    writer: WriteHalf<S>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> FakeServer<S> {
    pub fn new(stream: S) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self {
            lines: LineReader::new(reader),
            writer,
        }
    }

    /// The next line of the client, or `None` once it closed the connection.
    async fn next(&mut self) -> Option<String> {
        let line = timeout(LIMIT, self.lines.next())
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
