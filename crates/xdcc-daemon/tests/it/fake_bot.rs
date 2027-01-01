//! A bot that sends a file over a loopback socket.

use aws_lc_rs::digest::{SHA256, digest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use xdcc_daemon::offer::Offer;

use crate::fake_server;

pub struct FakeBot(TcpListener);

impl FakeBot {
    pub async fn bind() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    /// The `DCC SEND` message for a file of `size` bytes.
    pub fn offer_line(&self, size: usize) -> String {
        let port = self.0.local_addr().unwrap().port();
        format!("\u{1}DCC SEND made-up.mkv 2130706433 {port} {size}\u{1}")
    }

    pub fn offer(&self, size: usize) -> Offer {
        Offer::parse(&self.offer_line(size), true).unwrap().unwrap()
    }

    pub async fn accept(&self) -> TcpStream {
        fake_server::accept(&self.0).await
    }
}

/// The same bytes every time, so that a lost or repeated piece shows.
pub fn file(size: usize) -> Vec<u8> {
    (0..size).map(|at| (at % 251) as u8).collect()
}

pub fn sha256(bytes: &[u8]) -> Vec<u8> {
    digest(&SHA256, bytes).as_ref().to_vec()
}

/// Reads ACKs until one says that `count` bytes arrived.
pub async fn acked(stream: &mut TcpStream, count: usize) {
    while stream.read_u32().await.unwrap() as usize != count {}
}

/// Closes the sending side, and keeps reading ACKs until the daemon leaves.
pub async fn finish(mut stream: TcpStream) {
    stream.shutdown().await.unwrap();
    // A reset is as good as a close here.
    let _ = stream.read_to_end(&mut Vec::new()).await;
}
