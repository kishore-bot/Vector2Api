//! Connects quinn (QUIC) to h3 (HTTP/3), server side only.
//!
//! Follows the structure of the `h3-quinn` crate (MIT). It differs in two
//! ways: it tells the server when a client gives up on a request, and reading
//! a stream needs no boxed future.

use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes};
use futures_util::stream::{self, Stream, StreamExt};
use h3::error::Code;
use h3::quic::{self, ConnectionErrorIncoming, StreamErrorIncoming, StreamId, WriteBuf};
use quinn::VarInt;

type Accepting<T> = Pin<Box<dyn Stream<Item = Result<T, quinn::ConnectionError>> + Send>>;
type Bidi = (quinn::SendStream, quinn::RecvStream);

/// Completes when the client stops reading the response or disconnects.
pub(crate) type ClientGone = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The bytes a request stream may deliver before its head is read. h3 takes a
/// HEADERS frame of up to 1 MiB into memory before it checks the field size,
/// so the budget stops a client that declares a huge head and keeps sending.
/// The request stores `HEAD_READ` once it has the head. The stream stores
/// `STREAM_ENDED` when the client has ended it and everything is read.
pub(crate) type HeadBudget = Arc<AtomicUsize>;

pub(crate) const HEAD_READ: usize = usize::MAX;
pub(crate) const STREAM_ENDED: usize = usize::MAX - 1;

/// Holds the `ClientGone` and the `HeadBudget` of the stream that was accepted
/// last. h3 does not expose the QUIC stream, so the accept loop collects them here.
#[derive(Clone, Default)]
pub(crate) struct LastAccepted(Arc<Mutex<Option<(ClientGone, HeadBudget)>>>);

impl LastAccepted {
    fn set(&self, gone: ClientGone, head: HeadBudget) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some((gone, head));
    }

    pub(crate) fn take(&self) -> Option<(ClientGone, HeadBudget)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

pub(crate) struct Connection {
    bidi: Accepting<Bidi>,
    uni: Accepting<quinn::RecvStream>,
    opener: Opener,
    last: LastAccepted,
    head_bytes: usize,
}

impl Connection {
    /// `head_bytes` is the `HeadBudget` of each request stream.
    pub(crate) fn new(conn: quinn::Connection, last: LastAccepted, head_bytes: usize) -> Self {
        Self {
            bidi: Box::pin(stream::unfold(conn.clone(), |conn| async move {
                Some((conn.accept_bi().await, conn))
            })),
            uni: Box::pin(stream::unfold(conn.clone(), |conn| async move {
                Some((conn.accept_uni().await, conn))
            })),
            opener: Opener { conn, uni: None },
            last,
            head_bytes,
        }
    }
}

impl<B: Buf> quic::Connection<B> for Connection {
    type RecvStream = RecvStream;
    type OpenStreams = Opener;

    fn poll_accept_recv(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<RecvStream, ConnectionErrorIncoming>> {
        let recv = ready!(self.uni.poll_next_unpin(cx)).expect("accepting never ends");
        Poll::Ready(
            recv.map(|stream| RecvStream { stream, head: None })
                .map_err(connection_error),
        )
    }

    fn poll_accept_bidi(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<BidiStream<B>, ConnectionErrorIncoming>> {
        let (send, recv) = ready!(self.bidi.poll_next_unpin(cx))
            .expect("accepting never ends")
            .map_err(connection_error)?;
        let stopped = send.stopped();
        let head = Arc::new(AtomicUsize::new(self.head_bytes));
        self.last.set(
            Box::pin(async move {
                let _ = stopped.await;
            }),
            head.clone(),
        );
        Poll::Ready(Ok(BidiStream {
            send: SendStream::new(send),
            recv: RecvStream {
                stream: recv,
                head: Some(head),
            },
        }))
    }

    fn opener(&self) -> Opener {
        Opener {
            conn: self.opener.conn.clone(),
            uni: None,
        }
    }
}

impl<B: Buf> quic::OpenStreams<B> for Connection {
    type BidiStream = BidiStream<B>;
    type SendStream = SendStream<B>;

    fn poll_open_bidi(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<BidiStream<B>, StreamErrorIncoming>> {
        self.opener.poll_open_bidi(cx)
    }

    fn poll_open_send(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<SendStream<B>, StreamErrorIncoming>> {
        self.opener.poll_open_send(cx)
    }

    fn close(&mut self, code: Code, reason: &[u8]) {
        quic::OpenStreams::<B>::close(&mut self.opener, code, reason);
    }
}

/// Opens the server's control streams.
pub(crate) struct Opener {
    conn: quinn::Connection,
    uni: Option<Accepting<quinn::SendStream>>,
}

impl<B: Buf> quic::OpenStreams<B> for Opener {
    type BidiStream = BidiStream<B>;
    type SendStream = SendStream<B>;

    fn poll_open_bidi(
        &mut self,
        _: &mut Context<'_>,
    ) -> Poll<Result<BidiStream<B>, StreamErrorIncoming>> {
        Poll::Ready(Err(misuse("an HTTP/3 server never opens a request")))
    }

    fn poll_open_send(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<SendStream<B>, StreamErrorIncoming>> {
        let uni = self.uni.get_or_insert_with(|| {
            Box::pin(stream::unfold(self.conn.clone(), |conn| async move {
                Some((conn.open_uni().await, conn))
            }))
        });
        let send = ready!(uni.poll_next_unpin(cx)).expect("opening never ends");
        Poll::Ready(send.map(SendStream::new).map_err(|e| {
            StreamErrorIncoming::ConnectionErrorIncoming {
                connection_error: connection_error(e),
            }
        }))
    }

    fn close(&mut self, code: Code, reason: &[u8]) {
        self.conn.close(var_int(code.value()), reason);
    }
}

pub(crate) struct BidiStream<B: Buf> {
    send: SendStream<B>,
    recv: RecvStream,
}

impl<B: Buf> quic::BidiStream<B> for BidiStream<B> {
    type SendStream = SendStream<B>;
    type RecvStream = RecvStream;

    fn split(self) -> (SendStream<B>, RecvStream) {
        (self.send, self.recv)
    }
}

impl<B: Buf> quic::RecvStream for BidiStream<B> {
    type Buf = Bytes;

    fn poll_data(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Option<Bytes>, StreamErrorIncoming>> {
        self.recv.poll_data(cx)
    }

    fn stop_sending(&mut self, code: u64) {
        self.recv.stop_sending(code);
    }

    fn recv_id(&self) -> StreamId {
        self.recv.recv_id()
    }
}

impl<B: Buf> quic::SendStream<B> for BidiStream<B> {
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
        self.send.poll_ready(cx)
    }

    fn send_data<T: Into<WriteBuf<B>>>(&mut self, data: T) -> Result<(), StreamErrorIncoming> {
        self.send.send_data(data)
    }

    fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
        self.send.poll_finish(cx)
    }

    fn reset(&mut self, code: u64) {
        self.send.reset(code);
    }

    fn send_id(&self) -> StreamId {
        self.send.send_id()
    }
}

impl<B: Buf> quic::SendStreamUnframed<B> for BidiStream<B> {
    fn poll_send<D: Buf>(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut D,
    ) -> Poll<Result<usize, StreamErrorIncoming>> {
        self.send.poll_send(cx, buf)
    }
}

pub(crate) struct RecvStream {
    stream: quinn::RecvStream,
    /// Only on request streams.
    head: Option<HeadBudget>,
}

impl quic::RecvStream for RecvStream {
    type Buf = Bytes;

    fn poll_data(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Option<Bytes>, StreamErrorIncoming>> {
        let left = self
            .head
            .as_ref()
            .map_or(HEAD_READ, |head| head.load(Relaxed));
        if left == 0 {
            return Poll::Ready(Err(StreamErrorIncoming::StreamTerminated {
                error_code: Code::H3_EXCESSIVE_LOAD.value(),
            }));
        }
        // The read future keeps no state between polls: quinn stores the waker
        // in the connection. So a new one per poll is safe and free.
        let chunk = ready!(pin!(self.stream.read_chunk(left, true)).poll(cx));
        Poll::Ready(match chunk {
            Ok(chunk) => {
                if let (Some(head), Some(chunk)) = (&self.head, &chunk) {
                    // Only this reader lowers the budget. If the head was
                    // read meanwhile, the swap fails and the budget stays off.
                    if left < STREAM_ENDED {
                        let rest = left.saturating_sub(chunk.bytes.len());
                        let _ = head.compare_exchange(left, rest, Relaxed, Relaxed);
                    }
                } else if let Some(head) = &self.head {
                    head.store(STREAM_ENDED, Relaxed);
                }
                Ok(chunk.map(|c| c.bytes))
            }
            Err(quinn::ReadError::Reset(code)) => Err(StreamErrorIncoming::StreamTerminated {
                error_code: code.into_inner(),
            }),
            Err(quinn::ReadError::ConnectionLost(e)) => {
                Err(StreamErrorIncoming::ConnectionErrorIncoming {
                    connection_error: connection_error(e),
                })
            }
            Err(other) => Err(StreamErrorIncoming::Unknown(Box::new(other))),
        })
    }

    fn stop_sending(&mut self, code: u64) {
        // Fails only when the stream already ended, which is fine here.
        let _ = self.stream.stop(var_int(code));
    }

    fn recv_id(&self) -> StreamId {
        stream_id(self.stream.id())
    }
}

pub(crate) struct SendStream<B: Buf> {
    stream: quinn::SendStream,
    writing: Option<WriteBuf<B>>,
}

impl<B: Buf> SendStream<B> {
    fn new(stream: quinn::SendStream) -> Self {
        Self {
            stream,
            writing: None,
        }
    }
}

/// Bytes without an HTTP/3 frame, for the stream of a session.
impl<B: Buf> quic::SendStreamUnframed<B> for SendStream<B> {
    fn poll_send<D: Buf>(
        &mut self,
        cx: &mut Context<'_>,
        buf: &mut D,
    ) -> Poll<Result<usize, StreamErrorIncoming>> {
        ready!(quic::SendStream::<B>::poll_ready(self, cx))?;
        let written = ready!(Pin::new(&mut self.stream).poll_write(cx, buf.chunk()))
            .map_err(write_error)?;
        buf.advance(written);
        Poll::Ready(Ok(written))
    }
}

impl<B: Buf> quic::SendStream<B> for SendStream<B> {
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
        if let Some(data) = &mut self.writing {
            while data.has_remaining() {
                let written = ready!(Pin::new(&mut self.stream).poll_write(cx, data.chunk()))
                    .map_err(write_error)?;
                data.advance(written);
            }
        }
        self.writing = None;
        Poll::Ready(Ok(()))
    }

    fn send_data<T: Into<WriteBuf<B>>>(&mut self, data: T) -> Result<(), StreamErrorIncoming> {
        if self.writing.is_some() {
            return Err(misuse("send_data called before the last write ended"));
        }
        self.writing = Some(data.into());
        Ok(())
    }

    fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
        // Flush first, or the end of the last frame is lost.
        ready!(self.poll_ready(cx))?;
        Poll::Ready(
            self.stream
                .finish()
                .map_err(|e| StreamErrorIncoming::Unknown(Box::new(e))),
        )
    }

    fn reset(&mut self, code: u64) {
        let _ = self.stream.reset(var_int(code));
    }

    fn send_id(&self) -> StreamId {
        stream_id(self.stream.id())
    }
}

fn var_int(code: u64) -> VarInt {
    VarInt::from_u64(code).unwrap_or(VarInt::MAX)
}

fn stream_id(id: quinn::StreamId) -> StreamId {
    u64::from(id)
        .try_into()
        .expect("quinn ids are valid stream ids")
}

fn misuse(what: &str) -> StreamErrorIncoming {
    StreamErrorIncoming::ConnectionErrorIncoming {
        connection_error: ConnectionErrorIncoming::InternalError(what.to_string()),
    }
}

fn write_error(e: quinn::WriteError) -> StreamErrorIncoming {
    match e {
        quinn::WriteError::Stopped(code) => StreamErrorIncoming::StreamTerminated {
            error_code: code.into_inner(),
        },
        quinn::WriteError::ConnectionLost(e) => StreamErrorIncoming::ConnectionErrorIncoming {
            connection_error: connection_error(e),
        },
        other => StreamErrorIncoming::Unknown(Box::new(other)),
    }
}

fn connection_error(e: quinn::ConnectionError) -> ConnectionErrorIncoming {
    match e {
        quinn::ConnectionError::ApplicationClosed(close) => {
            ConnectionErrorIncoming::ApplicationClose {
                error_code: close.error_code.into(),
            }
        }
        quinn::ConnectionError::ConnectionClosed(close) => {
            ConnectionErrorIncoming::ConnectionClosed {
                error_code: close.error_code.into(),
            }
        }
        quinn::ConnectionError::TimedOut => ConnectionErrorIncoming::Timeout,
        other => ConnectionErrorIncoming::Undefined(Arc::new(other)),
    }
}
