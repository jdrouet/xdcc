//! A bot that sends a file over a loopback socket.

use std::net::SocketAddr;

use aws_lc_rs::digest::{SHA256, digest};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use xdcc_daemon::offer::Offer;

use crate::fake_server;

pub struct FakeBot(TcpListener);

impl FakeBot {
    pub async fn bind() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    /// A bot whose kernel holds little of what it has yet to send.
    pub fn with_small_buffer() -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_send_buffer_size(8 * 1024).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        Self(socket.listen(1).unwrap())
    }

    pub fn address(&self) -> SocketAddr {
        self.0.local_addr().unwrap()
    }

    /// The `DCC SEND` message for a file of `size` bytes.
    pub fn offer_line(&self, size: usize) -> String {
        self.offer_line_named("made-up.mkv", size)
    }

    pub fn offer_line_named(&self, name: &str, size: usize) -> String {
        let port = self.address().port();
        format!("\u{1}DCC SEND {name} 2130706433 {port} {size}\u{1}")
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
