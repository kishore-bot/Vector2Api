//! One QUIC connection: accepts its requests, and closes it when idle or draining.

use std::future::poll_fn;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::task::Poll;
use std::time::Duration;

use bytes::Bytes;
use h3::error::Code;
use h3::quic::RecvStream;
use h3::server::RequestResolver;
use quinn::Incoming;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::quic::{BidiStream, Connection, HEAD_READ, LastAccepted};
use super::request::request;
use super::shared::Shared;
use super::{DataStream, close_code, reached};
use crate::webtransport::{Takeover, refuse};
use crate::addresses::AddressSeat;
use crate::{Limits, Phase};

pub(super) async fn connection(
    incoming: Incoming,
    shared: Arc<Shared>,
    mut phase: watch::Receiver<Phase>,
    _seat: AddressSeat,
) {
    let limits = &shared.limits;
    let last = LastAccepted::default();
    // Only an app with session routes offers WebTransport.
    let sessions = shared.service.has_sessions();
    let setup = async {
        let quic = incoming.await.ok()?;
        let mut builder = h3::server::builder();
        builder
            .max_field_section_size(limits.max_header_bytes)
            .send_grease(false);
        if sessions {
            builder
                .enable_extended_connect(true)
                .enable_datagram(true)
                .enable_webtransport(true)
                .max_webtransport_sessions(1);
        }
        let h3 = builder
            .build::<_, Bytes>(Connection::new(
                quic.clone(),
                last.clone(),
                head_bytes(limits),
            ))
            .await
            .ok()?;
        Some((quic, h3))
    };
    let Ok(Some((quic, mut h3))) = timeout(limits.handshake_timeout, setup).await else {
        return;
    };
    // Dropping the set on return cancels every request of this connection.
    let mut requests = JoinSet::new();
    let mut draining = false;
    let (ask, mut takeovers) = mpsc::channel(1);
    let takeover = sessions.then(|| Takeover { ask, phase: phase.clone() });
    // Set once a request took the connection for a session: where the stream of
    // the client goes. Its inner value is taken when the stream arrives.
    let mut session: Option<Option<oneshot::Sender<DataStream>>> = None;
    // QUIC pings reset the QUIC idle timer, so they could hold a connection
    // without requests forever. Zero turns this off, as it does for QUIC.
    let idle = Some(limits.idle_timeout).filter(|idle| !idle.is_zero());
    let mut quiet_since = Instant::now();
    loop {
        // Time for the last response to arrive before the connection closes.
        let quiet = Duration::from_millis(100) + 4 * quic.rtt();
        let idle_end = idle.map(|idle| quiet_since + idle);
        tokio::select! {
            // In this order: the stream of a session comes after its request has asked
            // for it. The arm that accepts is last, so that it starves none.
            biased;
            Some(give) = takeovers.recv(), if session.is_none() => {
                session = Some(Some(give));
                // One session. A second CONNECT is refused; one that already asked
                // ends, as its sender is dropped here.
                takeovers.close();
                while takeovers.try_recv().is_ok() {}
            }
            Some(_) = requests.join_next() => {
                if requests.is_empty() {
                    // A connection carries one session, and nothing after it.
                    if session.is_some() {
                        let _ = timeout(quiet, quic.closed()).await;
                        break;
                    }
                    quiet_since = Instant::now();
                }
            }
            () = reached(&mut phase, Phase::Drain), if !draining => {
                draining = true;
                // GOAWAY: the client must send later requests elsewhere. One
                // more request is allowed, so none is refused without notice.
                if h3.shutdown(1).await.is_err() {
                    break;
                }
            }
            () = sleep_until(idle_end.unwrap_or(quiet_since)),
                if !draining && requests.is_empty() && idle_end.is_some() =>
            {
                draining = true;
                if h3.shutdown(1).await.is_err() {
                    break;
                }
            }
            accepted = accept(&mut h3, session.is_some()) => match accepted {
                Accepted::Request(Some(resolver)) => {
                    let (gone, head) = last.take().unzip();
                    requests.spawn(request(resolver, gone, head, shared.clone(), quic.remote_address().ip(), takeover.clone()));
                }
                // The client said goodbye and has all its answers.
                Accepted::Request(None) => {
                    let _ = timeout(quiet, quic.closed()).await;
                    break;
                }
                // An HTTP/3 request on this connection lands here and is refused.
                Accepted::Stream(stream) => match (session.as_mut().and_then(Option::take), last.take()) {
                    (Some(give), Some((delivered, head))) => {
                        // Not a request head: the limit of a head does not count.
                        head.store(HEAD_READ, Relaxed);
                        let _ = give.send(DataStream { stream, delivered });
                    }
                    _ => refuse(stream),
                },
                Accepted::Broken => break,
            },
            () = sleep(quiet), if draining && requests.is_empty() => break,
        }
    }
    quic.close(close_code(), b"");
}

enum Accepted {
    /// None: the client said goodbye.
    Request(Option<RequestResolver<Connection, Bytes>>),
    /// A stream on a connection that carries a session.
    Stream(BidiStream<Bytes>),
    Broken,
}

/// The next request, or with `session` the next stream. The control streams of
/// HTTP/3 stay driven, and streams of one direction are refused.
async fn accept(h3: &mut h3::server::Connection<Connection, Bytes>, session: bool) -> Accepted {
    if !session {
        return h3.accept().await.map_or(Accepted::Broken, Accepted::Request);
    }
    poll_fn(|cx| {
        while let Poll::Ready(frame) = h3.inner.poll_control(cx) {
            if frame.is_err() {
                return Poll::Ready(Accepted::Broken);
            }
        }
        for (_, mut stream) in h3.inner.accepted_streams_mut().wt_uni_streams.drain(..) {
            stream.stop_sending(Code::H3_REQUEST_REJECTED.value());
        }
        h3.inner.poll_accept_bi(cx).map(|stream| stream.map_or(Accepted::Broken, Accepted::Stream))
    })
    .await
}

/// What a request stream may deliver before its head is read: the head as
/// QPACK may send it in the worst case, and room for small unknown frames.
fn head_bytes(limits: &Limits) -> usize {
    usize::try_from(limits.max_header_bytes)
        .unwrap_or(usize::MAX)
        .saturating_mul(4)
        .saturating_add(4096)
}
