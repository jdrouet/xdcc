//! Receives the file a bot offers, as the body of an HTTP response.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use hyper::body::{Body, Bytes, Frame, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::{Sleep, sleep, timeout};

use crate::offer::Offer;

/// For the connection, then for the first byte.
const CONNECT_LIMIT: Duration = Duration::from_secs(30);
/// How long a bot that stays connected has to send too much.
const SETTLE_LIMIT: Duration = Duration::from_secs(5);
const BUFFER: usize = 32 * 1024;

/// A connected transfer. Dropping it closes the connection.
pub struct Transfer {
    /// `None` once the transfer is over.
    stream: Option<TcpStream>,
    size: u64,
    received: u64,
    /// What the body has yet to yield.
    remaining: u64,
    buffer: Box<[u8]>,
    ack: Ack,
    /// The last bytes, held until we know that no more follow.
    last: Option<(Bytes, Pin<Box<Sleep>>)>,
}

impl Transfer {
    /// Connects to the bot and waits for the first byte. The bot sends from `position`.
    pub async fn connect(offer: &Offer, position: u64) -> io::Result<Self> {
        if position >= offer.size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the position is not inside the file",
            ));
        }
        let address = SocketAddr::new(offer.address, offer.port);
        let stream = limited(TcpStream::connect(address)).await?;
        if limited(stream.peek(&mut [0])).await? == 0 {
            return Err(short());
        }
        Ok(Self {
            stream: Some(stream),
            size: offer.size,
            received: position,
            remaining: offer.size - position,
            buffer: vec![0; BUFFER].into_boxed_slice(),
            ack: Ack::new(position, offer.size),
            last: None,
        })
    }

    /// Whether the body yielded the whole file.
    pub fn is_complete(&self) -> bool {
        self.remaining == 0
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    /// The size the bot announced.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The next bytes of the file. The caller closes the connection on anything final.
    fn poll_bytes(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Bytes>> {
        loop {
            let Some(stream) = &mut self.stream else {
                return Poll::Ready(Err(io::Error::other("the transfer failed")));
            };
            self.ack.poll(stream, self.received, cx);
            let mut buffer = ReadBuf::new(&mut self.buffer);
            let read = Pin::new(stream).poll_read(cx, &mut buffer);
            let bytes = buffer.filled();
            if let Some((last, settle)) = &mut self.last {
                // A close or a reset ends it as well as the time does.
                match read {
                    Poll::Ready(Ok(())) if !bytes.is_empty() => {
                        return Poll::Ready(Err(too_long()));
                    }
                    Poll::Ready(_) => {}
                    Poll::Pending => std::task::ready!(settle.as_mut().poll(cx)),
                }
                return Poll::Ready(Ok(std::mem::take(last)));
            }
            std::task::ready!(read)?;
            if bytes.is_empty() {
                return Poll::Ready(Err(short()));
            }
            let received = self.received + bytes.len() as u64;
            if received > self.size {
                return Poll::Ready(Err(too_long()));
            }
            let bytes = Bytes::copy_from_slice(bytes);
            self.received = received;
            if received == self.size {
                self.last = Some((bytes, Box::pin(sleep(SETTLE_LIMIT))));
                continue;
            }
            if let Some(stream) = &mut self.stream {
                self.ack.poll(stream, received, cx);
            }
            return Poll::Ready(Ok(bytes));
        }
    }
}

impl Body for Transfer {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let transfer = self.get_mut();
        if transfer.is_complete() {
            return Poll::Ready(None);
        }
        let bytes = std::task::ready!(transfer.poll_bytes(cx));
        match &bytes {
            Ok(bytes) => transfer.remaining -= bytes.len() as u64,
            Err(_) => transfer.stream = None,
        }
        if transfer.is_complete() {
            transfer.stream = None;
        }
        Poll::Ready(Some(bytes.map(Frame::data)))
    }

    fn is_end_stream(&self) -> bool {
        self.is_complete()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}

/// Tells the bot how much arrived, without ever waiting for it to listen.
#[derive(Default)]
struct Ack {
    line: [u8; 4],
    /// Bytes of `line` still to write.
    left: usize,
    /// The count `line` holds.
    count: u64,
    broken: bool,
    /// Until one is sent: iroffer takes a first ACK up to this as the start of 64-bit ones.
    unsafe_first: Option<u32>,
}

impl Ack {
    fn new(position: u64, size: u64) -> Self {
        Self {
            count: position,
            unsafe_first: Some(position.min(size >> 32) as u32),
            ..Self::default()
        }
    }

    fn poll(&mut self, stream: &mut TcpStream, received: u64, cx: &mut Context<'_>) {
        while !self.broken {
            if self.left == 0 {
                // Nothing before the first byte: a bot can read 0 as 64-bit ACKs.
                let unsafe_first = self.unsafe_first.map(u64::from);
                if self.count == received
                    || unsafe_first.is_some_and(|max| u64::from(received as u32) <= max)
                {
                    return;
                }
                self.unsafe_first = None;
                self.line = ack(received);
                self.left = self.line.len();
                self.count = received;
            }
            let unwritten = self.line.len() - self.left;
            let rest = self.line.get(unwritten..).unwrap_or_default();
            match Pin::new(&mut *stream).poll_write(cx, rest) {
                Poll::Ready(Ok(written)) if written > 0 => self.left -= written,
                // Only reading decides how the transfer ends.
                Poll::Ready(_) => self.broken = true,
                Poll::Pending => return,
            }
        }
    }
}

// Wraps past 4 GiB, as bots expect.
fn ack(received: u64) -> [u8; 4] {
    (received as u32).to_be_bytes()
}

async fn limited<T>(work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    let done = timeout(CONNECT_LIMIT, work).await;
    done.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the bot did not answer"))?
}

fn short() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "the bot closed before the end",
    )
}

fn too_long() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the bot sent more than announced",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_count_sent_back_wraps_after_4_gib() {
        assert_eq!(ack(1), [0, 0, 0, 1]);
        assert_eq!(ack(u64::from(u32::MAX)), [0xff; 4]);
        assert_eq!(ack(1 << 32), [0; 4]);
        assert_eq!(ack((1 << 32) + 5), [0, 0, 0, 5]);
    }
}
