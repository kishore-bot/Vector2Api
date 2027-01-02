//! The socket under HTTP: bytes read early come back, every write has a deadline, and a
//! close waits for what the client still sends.

use std::future::Future as _;
use std::io::{self, Cursor, IoSlice};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep, sleep};

use crate::Limits;

/// A client that is silent for this long after the answer gets nothing more.
const LINGER_SILENCE: Duration = Duration::from_secs(2);

/// So many times the largest body is read and dropped after an early answer.
const LINGER_BODIES: usize = 8;

pub(super) fn replay<T, P>(prefix: P, io: T) -> impl AsyncRead + AsyncWrite + Unpin
where
    T: AsyncRead + AsyncWrite + Unpin,
    P: AsRef<[u8]> + Unpin,
{
    let (reader, writer) = tokio::io::split(io);
    tokio::io::join(Cursor::new(prefix).chain(reader), writer)
}

/// What a connection still takes after an answer that came before the end of its request.
/// A close with unread bytes resets the connection, and the client may lose the answer
/// (RFC 9112, section 9.6).
pub(super) struct Linger {
    /// Whether an answer closed the connection early.
    early: Arc<AtomicBool>,
    /// Bytes that are still read and dropped.
    left: usize,
    /// For all of it, from the close on.
    whole: Duration,
    /// The end of the silence, and the end of it all.
    until: Option<(Pin<Box<Sleep>>, Instant)>,
}

impl Linger {
    pub(super) fn new(early: Arc<AtomicBool>, limits: &Limits) -> Self {
        Self {
            early,
            left: limits.max_body_bytes.saturating_mul(LINGER_BODIES),
            whole: limits.request_deadline,
            until: None,
        }
    }

    /// Reads and drops until the client is done, or one of the limits is reached.
    fn poll<T: AsyncRead + Unpin>(&mut self, io: &mut T, cx: &mut Context<'_>) -> Poll<()> {
        let (silence, end) = self.until.get_or_insert_with(|| {
            let end = Instant::now() + self.whole;
            (Box::pin(sleep(LINGER_SILENCE.min(self.whole))), end)
        });
        let mut space = [std::mem::MaybeUninit::uninit(); 4096];
        loop {
            let mut piece = ReadBuf::uninit(&mut space);
            match Pin::new(&mut *io).poll_read(cx, &mut piece) {
                Poll::Pending => return silence.as_mut().poll(cx),
                Poll::Ready(Ok(())) if !piece.filled().is_empty() && self.left > piece.filled().len() => {
                    self.left -= piece.filled().len();
                    let now = Instant::now();
                    if now >= *end {
                        return Poll::Ready(());
                    }
                    silence.as_mut().reset((now + LINGER_SILENCE).min(*end));
                }
                Poll::Ready(_) => return Poll::Ready(()),
            }
        }
    }
}

/// Put a deadline on a write or flush stalled by the TCP peer.
pub(super) struct WriteDeadline<T> {
    io: T,
    limit: Duration,
    stalled: Option<Pin<Box<Sleep>>>,
    linger: Option<Linger>,
    closed: bool,
}

impl<T> WriteDeadline<T> {
    pub(super) fn new(io: T, limit: Duration) -> Self {
        Self {
            io,
            limit,
            stalled: None,
            linger: None,
            closed: false,
        }
    }

    /// HTTP/1.1 only: HTTP/2 refuses one stream and keeps the connection.
    pub(super) fn lingering(self, linger: Linger) -> Self {
        Self {
            linger: Some(linger),
            ..self
        }
    }

    fn write<R>(
        &mut self,
        cx: &mut Context<'_>,
        poll: impl FnOnce(Pin<&mut T>, &mut Context<'_>) -> Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>>
    where
        T: Unpin,
    {
        match poll(Pin::new(&mut self.io), cx) {
            ready @ Poll::Ready(_) => {
                self.stalled = None;
                ready
            }
            Poll::Pending => {
                let timer = self
                    .stalled
                    .get_or_insert_with(|| Box::pin(sleep(self.limit)));
                match timer.as_mut().poll(cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(()) => Poll::Ready(Err(io::ErrorKind::TimedOut.into())),
                }
            }
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for WriteDeadline<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_read(cx, output)
    }
}

impl<T: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WriteDeadline<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        src: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.get_mut().write(cx, |io, cx| io.poll_write(cx, src))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        src: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.get_mut()
            .write(cx, |io, cx| io.poll_write_vectored(cx, src))
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().write(cx, AsyncWrite::poll_flush)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.closed {
            ready!(this.write(cx, AsyncWrite::poll_shutdown))?;
            this.closed = true;
        }
        match &mut this.linger {
            Some(linger) if linger.early.load(Relaxed) => linger.poll(&mut this.io, cx).map(Ok),
            _ => Poll::Ready(Ok(())),
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;
    use tokio::time::timeout;

    use super::*;

    #[tokio::test]
    async fn replay_preserves_prefix_and_the_live_io() {
        let (server, mut client) = tokio::io::duplex(16);
        let mut socket = replay(b"prefix", server);
        client.write_all(b"body").await.unwrap();
        let mut read = [0; 10];
        socket.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"prefixbody");
        socket.write_all(b"reply").await.unwrap();
        let mut read = [0; 5];
        client.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"reply");
    }

    #[tokio::test]
    async fn stalled_socket_write_has_a_deadline() {
        let (server, _client) = tokio::io::duplex(1);
        let mut socket = WriteDeadline::new(server, Duration::from_millis(10));
        socket.write_all(b"a").await.unwrap();
        let error = timeout(Duration::from_secs(1), socket.write_all(b"b"))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    fn lingering(io: tokio::io::DuplexStream, early: bool) -> WriteDeadline<tokio::io::DuplexStream> {
        let limits = Limits { max_body_bytes: 1000, request_deadline: Duration::from_secs(5), ..Limits::default() };
        WriteDeadline::new(io, Duration::from_secs(1)).lingering(Linger::new(Arc::new(AtomicBool::new(early)), &limits))
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_waits_for_what_is_still_sent_with_limits() {
        let started = Instant::now();
        let took = || started.elapsed().as_secs();
        // Nothing came early: the close is at once.
        let (server, _client) = tokio::io::duplex(64);
        lingering(server, false).shutdown().await.unwrap();
        assert_eq!(took(), 0);
        // The client is done: at once too.
        let (server, client) = tokio::io::duplex(64);
        drop(client);
        lingering(server, true).shutdown().await.unwrap();
        assert_eq!(took(), 0);
        // A silent client.
        let (server, _client) = tokio::io::duplex(64);
        lingering(server, true).shutdown().await.unwrap();
        assert_eq!(took(), 2);
        // One that sends a byte each second: the whole time is the limit.
        let (server, mut client) = tokio::io::duplex(64);
        let drip = tokio::spawn(async move {
            while client.write_all(b"x").await.is_ok() {
                sleep(Duration::from_secs(1)).await;
            }
        });
        lingering(server, true).shutdown().await.unwrap();
        assert_eq!(took(), 7);
        drip.await.unwrap();
        // One that sends without an end: the bytes are the limit.
        let (server, mut client) = tokio::io::duplex(64);
        let flood = tokio::spawn(async move {
            let mut sent = 0;
            while client.write_all(&[0; 64]).await.is_ok() {
                sent += 64;
            }
            sent
        });
        lingering(server, true).shutdown().await.unwrap();
        assert!((8000..8200).contains(&flood.await.unwrap()));
    }
}
