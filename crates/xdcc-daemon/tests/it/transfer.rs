use std::future::{pending, poll_fn};
use std::io::{self, ErrorKind};
use std::pin::Pin;
use std::time::Duration;

use hyper::body::{Body, Bytes};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use xdcc_daemon::transfer::Transfer;

use crate::fake_bot::{FakeBot, acked, file, finish, sha256};

/// A transfer of `size` bytes, and the bot running `send` on its end.
async fn connected<F, Fut>(size: usize, send: F) -> (Transfer, JoinHandle<Fut::Output>)
where
    F: FnOnce(TcpStream) -> Fut + Send + 'static,
    Fut: Future + Send + 'static,
    Fut::Output: Send,
{
    let bot = FakeBot::bind().await;
    let offer = bot.offer(size);
    let bot = tokio::spawn(async move { send(bot.accept().await).await });
    (Transfer::connect(&offer, 0).await.unwrap(), bot)
}

async fn next(transfer: &mut Transfer) -> Option<io::Result<Bytes>> {
    let frame = poll_fn(|cx| Pin::new(&mut *transfer).poll_frame(cx)).await;
    frame.map(|frame| frame.map(|frame| frame.into_data().unwrap()))
}

/// Everything the body yields, and the error it ends with.
async fn read(transfer: &mut Transfer) -> (Vec<u8>, Option<io::Error>) {
    let mut read = Vec::new();
    loop {
        match next(transfer).await {
            Some(Ok(bytes)) => {
                assert!(bytes.len() <= 32 * 1024);
                read.extend_from_slice(&bytes);
            }
            Some(Err(error)) => return (read, Some(error)),
            None => return (read, None),
        }
    }
}

#[tokio::test]
async fn relays_the_exact_bytes() {
    const SIZE: usize = 3 * 1024 * 1024 + 7;
    let (mut transfer, bot) = connected(SIZE, |mut stream| async move {
        stream.write_all(&file(SIZE)).await.unwrap();
        acked(&mut stream, SIZE).await;
    })
    .await;
    assert_eq!(transfer.size_hint().exact(), Some(SIZE as u64));

    let (bytes, error) = read(&mut transfer).await;

    assert!(error.is_none(), "{error:?}");
    assert_eq!(bytes.len(), SIZE);
    assert_eq!(sha256(&bytes), sha256(&file(SIZE)));
    assert!(transfer.is_complete() && transfer.is_end_stream());
    assert_eq!(transfer.received(), SIZE as u64);
    assert_eq!(transfer.size(), SIZE as u64);
    assert_eq!(transfer.size_hint().exact(), Some(0));
    bot.await.unwrap();
}

#[tokio::test]
async fn feeds_a_bot_that_waits_for_each_ack() {
    const PIECE: usize = 1000;
    let (mut transfer, bot) = connected(10 * PIECE, |mut stream| async move {
        for (number, piece) in file(10 * PIECE).chunks(PIECE).enumerate() {
            stream.write_all(piece).await.unwrap();
            acked(&mut stream, (number + 1) * PIECE).await;
        }
        finish(stream).await;
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert!(error.is_none(), "{error:?}");
    assert_eq!(bytes, file(10 * PIECE));
    bot.await.unwrap();
}

#[tokio::test]
async fn does_not_need_the_bot_to_read_the_acks() {
    const SIZE: usize = 1024 * 1024;
    let (mut transfer, bot) = connected(SIZE, |mut stream| async move {
        stream.write_all(&file(SIZE)).await.unwrap();
        stream.shutdown().await.unwrap();
        // Kept open: closing with unread ACKs would reset the connection.
        stream
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert!(error.is_none(), "{error:?}");
    assert_eq!(bytes.len(), SIZE);
    bot.await.unwrap();
}

#[tokio::test]
async fn fails_when_the_bot_stops_early() {
    let (mut transfer, bot) = connected(100_000, |mut stream| async move {
        stream.write_all(&file(50_000)).await.unwrap();
        finish(stream).await;
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert_eq!(error.unwrap().kind(), ErrorKind::UnexpectedEof);
    assert_eq!(bytes, file(50_000));
    assert!(!transfer.is_complete() && !transfer.is_end_stream());
    assert_eq!(transfer.received(), 50_000);
    // Never a clean end afterwards.
    assert!(next(&mut transfer).await.unwrap().is_err());
    bot.await.unwrap();
}

#[tokio::test]
async fn fails_on_one_byte_too_many_in_the_same_write() {
    let (mut transfer, bot) = connected(1000, |mut stream| async move {
        stream.write_all(&file(1001)).await.unwrap();
        stream
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert_eq!(error.unwrap().kind(), ErrorKind::InvalidData);
    assert!(bytes.len() < 1000);
    assert!(!transfer.is_complete());
    bot.await.unwrap();
}

#[tokio::test]
async fn holds_the_end_back_and_fails_on_a_later_byte() {
    const SIZE: usize = 100_000;
    let (mut transfer, bot) = connected(SIZE, |mut stream| async move {
        stream.write_all(&file(SIZE)).await.unwrap();
        acked(&mut stream, SIZE).await;
        stream.write_all(b"x").await.unwrap();
        stream
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert_eq!(error.unwrap().kind(), ErrorKind::InvalidData);
    assert!(bytes.len() < SIZE);
    assert!(!transfer.is_complete());
    bot.await.unwrap();
}

#[tokio::test]
async fn ends_and_closes_when_the_bot_stays_connected() {
    let (mut transfer, bot) = connected(1000, |mut stream| async move {
        stream.write_all(&file(1000)).await.unwrap();
        // Returns once the daemon closed.
        let mut acks = Vec::new();
        stream.read_to_end(&mut acks).await.unwrap();
        assert_eq!(acks, 1000_u32.to_be_bytes());
    })
    .await;
    tokio::time::pause();
    let since = Instant::now();

    let (bytes, error) = read(&mut transfer).await;

    assert!(error.is_none(), "{error:?}");
    assert_eq!(bytes, file(1000));
    assert!(since.elapsed() >= Duration::from_secs(5));
    assert!(since.elapsed() < Duration::from_secs(6));
    tokio::time::resume();
    // The transfer is still alive: the connection closed on its own.
    bot.await.unwrap();
    assert!(transfer.is_complete());
}

#[tokio::test]
async fn takes_a_reset_after_the_last_byte_as_the_end() {
    const SIZE: usize = 100_000;
    let (mut transfer, bot) = connected(SIZE, |mut stream| async move {
        stream.write_all(&file(SIZE)).await.unwrap();
        acked(&mut stream, SIZE).await;
        stream.set_zero_linger().unwrap();
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert!(error.is_none(), "{error:?}");
    assert_eq!(bytes, file(SIZE));
    bot.await.unwrap();
}

#[tokio::test]
async fn does_not_connect_to_a_bot_that_sends_nothing() {
    // Gone.
    let bot = FakeBot::bind().await;
    let offer = bot.offer(1);
    drop(bot);
    let refused = Transfer::connect(&offer, 0).await.err().unwrap();
    assert_eq!(refused.kind(), ErrorKind::ConnectionRefused);

    // Closes at once.
    let bot = FakeBot::bind().await;
    let offer = bot.offer(1);
    let (connected, ()) = tokio::join!(Transfer::connect(&offer, 0), async {
        drop(bot.accept().await);
    });
    assert_eq!(connected.err().unwrap().kind(), ErrorKind::UnexpectedEof);

    // Stays mute.
    let bot = FakeBot::bind().await;
    let offer = bot.offer(1);
    let since = Instant::now();
    let connected = tokio::select! {
        connected = Transfer::connect(&offer, 0) => connected,
        () = async {
            let _stream = bot.accept().await;
            tokio::time::pause();
            pending().await
        } => unreachable!(),
    };
    assert_eq!(connected.err().unwrap().kind(), ErrorKind::TimedOut);
    assert!(since.elapsed() >= Duration::from_secs(30));
}

/// A transfer resumed at `position`, and the bot running `send` on its end.
async fn resumed<F, Fut>(size: usize, position: usize, send: F) -> (Transfer, JoinHandle<()>)
where
    F: FnOnce(TcpStream) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send,
{
    let bot = FakeBot::bind().await;
    let offer = bot.offer(size);
    let bot = tokio::spawn(async move { send(bot.accept().await).await });
    let transfer = Transfer::connect(&offer, position as u64).await;
    (transfer.unwrap(), bot)
}

#[tokio::test]
async fn relays_the_tail_from_a_position() {
    const SIZE: usize = 100_000;
    const FROM: usize = 40_001;
    let (mut transfer, bot) = resumed(SIZE, FROM, |mut stream| async move {
        stream.write_all(&file(SIZE)[FROM..]).await.unwrap();
        acked(&mut stream, SIZE).await;
    })
    .await;
    assert_eq!(transfer.size_hint().exact(), Some((SIZE - FROM) as u64));

    let (bytes, error) = read(&mut transfer).await;

    assert!(error.is_none(), "{error:?}");
    assert_eq!(bytes, file(SIZE)[FROM..]);
    assert!(transfer.is_complete());
    assert_eq!(transfer.received(), SIZE as u64);
    assert_eq!(transfer.size(), SIZE as u64);
    bot.await.unwrap();
}

#[tokio::test]
async fn fails_on_one_byte_too_many_after_a_position() {
    let (mut transfer, bot) = resumed(1000, 400, |mut stream| async move {
        stream.write_all(&file(601)).await.unwrap();
        finish(stream).await;
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert_eq!(error.unwrap().kind(), ErrorKind::InvalidData);
    assert!(bytes.len() < 600);
    assert!(!transfer.is_complete());
    drop(transfer);
    bot.await.unwrap();
}

#[tokio::test]
async fn fails_when_the_bot_stops_early_after_a_position() {
    let (mut transfer, bot) = resumed(1000, 400, |mut stream| async move {
        stream.write_all(&file(599)).await.unwrap();
        finish(stream).await;
    })
    .await;

    let (bytes, error) = read(&mut transfer).await;

    assert_eq!(error.unwrap().kind(), ErrorKind::UnexpectedEof);
    assert_eq!(bytes, file(599));
    assert_eq!(transfer.received(), 999);
    assert!(!transfer.is_complete());
    drop(transfer);
    bot.await.unwrap();
}

#[tokio::test]
async fn refuses_a_position_outside_the_file_without_connecting() {
    let bot = FakeBot::bind().await;
    let offer = bot.offer(1000);
    // Connecting would now be refused.
    drop(bot);
    for position in [1000, 1001] {
        let refused = Transfer::connect(&offer, position).await.err().unwrap();
        assert_eq!(refused.kind(), ErrorKind::InvalidInput);
    }
}

#[tokio::test]
async fn does_not_start_with_an_ack_that_reads_as_64_bit() {
    const FOUR_GIB: u64 = 1 << 32;
    let bot = FakeBot::bind().await;
    let offer = bot.offer(5 << 30);
    let (transfer, mut stream) = tokio::join!(Transfer::connect(&offer, FOUR_GIB - 3), async {
        let mut stream = bot.accept().await;
        stream.write_all(&file(3)).await.unwrap();
        stream
    });
    let mut transfer = transfer.unwrap();

    // Wraps to 0.
    assert_eq!(next(&mut transfer).await.unwrap().unwrap().len(), 3);
    assert_eq!(transfer.received(), FOUR_GIB);
    stream.write_all(&file(10)).await.unwrap();
    assert_eq!(next(&mut transfer).await.unwrap().unwrap().len(), 10);
    drop(transfer);

    let mut acks = Vec::new();
    stream.read_to_end(&mut acks).await.unwrap();
    assert_eq!(acks, 10_u32.to_be_bytes());
}
