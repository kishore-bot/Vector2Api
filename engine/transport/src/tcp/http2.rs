//! HTTP/2, with an eye on peers that do not take their answers.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::HeaderValue;
use std::convert::Infallible;
use std::net::IpAddr;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::Request;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::server::conn::http2;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};
use tokio_rustls::server::TlsStream;

use super::State;
use super::body::{BodyFailure, TcpBody};
use super::io::{WriteDeadline, replay};
use crate::h1_head::{add_host, one_authority};

const H2_FRAME: u32 = 16 * 1024;
/// Of a public client. A connection of a peer has the limit of its listener: one
/// peer carries the calls of many users.
const H2_STREAMS: u32 = 32;
const H2_SEND_BUFFER: usize = 64 * 1024;
const H2_PART: usize = 16 * 1024;
const H2_STREAM_WINDOW: u32 = 128 * 1024;
const H2_CONNECTION_WINDOW: u32 = 256 * 1024;
const H2_PENDING_RESETS: usize = 16;
/// Refused streams in the life of a connection, then it is closed. Clients
/// such as Go start up to 100 streams before they know `H2_STREAMS`.
const H2_LOCAL_ERROR_RESETS: usize = 128;
const H2_TABLE: u32 = 1024;

pub(super) async fn h2_connection(mut tls: TlsStream<TcpStream>, state: Arc<State>, peer: IpAddr) {
    let limits = &state.limits;
    // Read once for the connection. None on a public listener.
    let certificate = match state.peers_only {
        true => match peer_certificate(&tls) {
            Some(value) => Some(value),
            None => return,
        },
        false => None,
    };
    let streams = match state.peers_only {
        true => limits.max_streams_per_connection,
        false => limits.max_streams_per_connection.min(H2_STREAMS),
    };
    // Replay the fixed-size HTTP/2 connection preface for Hyper's validation.
    // Before the HTTP/2 keep-alive starts, the peer must send the preface in time.
    let mut prefix = [0; 24];
    let preface = tokio::select! {
        preface = timeout(limits.handshake_timeout, tls.read_exact(&mut prefix)) => preface,
        () = state.stopped() => return,
    };
    if !matches!(preface, Ok(Ok(_))) {
        return;
    }
    // Zero turns the idle limit off, as it does for QUIC, and with it the ping.
    let idle = Some(limits.idle_timeout).filter(|idle| !idle.is_zero());
    let half_idle = idle.map(|idle| (idle / 2).max(Duration::from_millis(1)));
    let mut builder = http2::Builder::new(TokioExecutor::new());
    builder
        .timer(TokioTimer::new())
        .keep_alive_interval(half_idle)
        .keep_alive_timeout(half_idle.unwrap_or(limits.write_timeout))
        .adaptive_window(false)
        .max_concurrent_streams(streams)
        .max_frame_size(H2_FRAME)
        .max_header_list_size(u32::try_from(limits.max_header_bytes).unwrap_or(u32::MAX))
        .header_table_size(H2_TABLE)
        .max_local_error_reset_streams(H2_LOCAL_ERROR_RESETS)
        .max_pending_accept_reset_streams(H2_PENDING_RESETS)
        .initial_stream_window_size(H2_STREAM_WINDOW)
        .initial_connection_window_size(H2_CONNECTION_WINDOW)
        .max_send_buf_size(H2_SEND_BUFFER);
    let io = replay(prefix, WriteDeadline::new(tls, limits.write_timeout));
    let watch = Arc::new(Watch::default());
    let stall = limits.write_timeout;
    let service = service_fn({
        let watch = watch.clone();
        let state = state.clone();
        move |mut request: Request<Incoming>| {
            if let Some(certificate) = &certificate {
                // `insert` replaces whatever the client wrote under this name.
                let headers = request.headers_mut();
                headers.insert(crate::PEER_CERTIFICATE, certificate.clone());
            }
            let state = state.clone();
            let watch = watch.clone();
            async move {
                let waiting = watch.register();
                let requests = state.requests.as_ref().expect("HTTP/2 requires TCP HTTP");
                let reply = if one_authority(request.uri(), request.headers()) {
                    add_host(&mut request);
                    requests.respond(request, peer).await
                } else {
                    requests.misaddressed(request.method(), request.headers()).await
                };
                Ok::<_, Infallible>(reply.map(|body| Watched {
                    body,
                    rest: Bytes::new(),
                    watch,
                    waiting,
                }))
            }
        }
    });
    let conn = builder.serve_connection(TokioIo::new(io), service);
    tokio::pin!(conn);
    let period = (stall.min(idle.unwrap_or(stall)) / 4).max(Duration::from_millis(10));
    let mut check = interval(period);
    check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut quiet_since = Instant::now();
    let mut closing = None;
    let mut stop = state.stop.clone();
    let mut draining = false;
    let mut lifetime = pin!(sleep(limits.connection_lifetime));
    loop {
        tokio::select! {
            _ = conn.as_mut() => return,
            _ = stop.changed(), if !draining => {
                draining = true;
                conn.as_mut().graceful_shutdown();
            }
            // What runs ends as it would; new requests go to another connection.
            () = lifetime.as_mut(), if !draining => {
                draining = true;
                conn.as_mut().graceful_shutdown();
            }
            _ = check.tick() => match watch.check(period, stall) {
                // A peer that grants no flow-control window keeps a response
                // and its admission forever. Treat it as a stalled write.
                Activity::Stalled => return,
                Activity::Busy => quiet_since = Instant::now(),
                // Keep-alive pings alone must not hold a connection forever.
                Activity::Quiet => match closing {
                    // Told to go, and nothing runs: a peer that does not answer is left.
                    None if draining => closing = Some(Instant::now()),
                    None if idle.is_some_and(|idle| quiet_since.elapsed() >= idle) => {
                        closing = Some(Instant::now());
                        conn.as_mut().graceful_shutdown();
                    }
                    // Hyper waits for the peer to take what is left. Each
                    // stream holds at most one part, so that is one write.
                    Some(since) if since.elapsed() >= stall => return,
                    _ => {}
                },
            },
        }
    }
}

/// The certificate that the peer proved it owns in this handshake, as base64.
fn peer_certificate(tls: &TlsStream<TcpStream>) -> Option<HeaderValue> {
    let leaf = tls.get_ref().1.peer_certificates()?.first()?;
    HeaderValue::from_str(&STANDARD.encode(leaf)).ok()
}

enum Activity {
    /// A response has waited for the peer for too long.
    Stalled,
    /// A request or a response is open.
    Busy,
    Quiet,
}

/// The open requests of one HTTP/2 connection, and whether their responses
/// wait for the peer. Hyper polls a body again only when the peer's
/// flow-control window has room, so a frame that waits is a write that waits.
#[derive(Default)]
struct Watch {
    /// Counts checks. A waiting body holds the count of when it started to wait.
    epoch: AtomicU64,
    bodies: Mutex<Vec<Weak<AtomicU64>>>,
}

impl Watch {
    fn register(&self) -> Arc<AtomicU64> {
        let waiting = Arc::new(AtomicU64::new(0));
        let mut bodies = self.bodies.lock().unwrap_or_else(PoisonError::into_inner);
        if bodies.len() >= 64 {
            bodies.retain(|body| body.strong_count() > 0);
        }
        bodies.push(Arc::downgrade(&waiting));
        waiting
    }

    /// Advances the count and finds a body that waited longer than `limit`.
    fn check(&self, period: Duration, limit: Duration) -> Activity {
        let now = self.epoch.fetch_add(1, Relaxed) + 1;
        let checks = u64::try_from(limit.as_nanos() / period.as_nanos().max(1))
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut bodies = self.bodies.lock().unwrap_or_else(PoisonError::into_inner);
        bodies.retain(|body| body.strong_count() > 0);
        let stalled = bodies.iter().filter_map(Weak::upgrade).any(|body| {
            let since = body.load(Relaxed);
            since != 0 && now.saturating_sub(since) >= checks
        });
        match (stalled, bodies.is_empty()) {
            (true, _) => Activity::Stalled,
            (false, false) => Activity::Busy,
            (false, true) => Activity::Quiet,
        }
    }
}

/// A response body that tells its connection's `Watch` when it waits.
///
/// Hyper hands a whole frame to h2 once the peer grants one byte, and then
/// drops the body. So a large frame goes out in parts of `H2_PART` bytes:
/// what h2 holds without a body to watch stays small.
struct Watched {
    body: TcpBody,
    rest: Bytes,
    watch: Arc<Watch>,
    waiting: Arc<AtomicU64>,
}

impl Body for Watched {
    type Data = Bytes;
    type Error = BodyFailure;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyFailure>>> {
        let this = self.get_mut();
        let frame = if this.rest.is_empty() {
            match Pin::new(&mut this.body).poll_frame(cx) {
                Poll::Ready(Some(Ok(frame))) => Poll::Ready(Some(Ok(match frame.into_data() {
                    Ok(mut data) => {
                        if data.len() > H2_PART {
                            this.rest = data.split_off(H2_PART);
                        }
                        Frame::data(data)
                    }
                    Err(frame) => frame,
                }))),
                other => other,
            }
        } else {
            let part = this.rest.split_to(this.rest.len().min(H2_PART));
            Poll::Ready(Some(Ok(Frame::data(part))))
        };
        // From a frame on, Hyper holds it until the peer has room for it.
        let since = match &frame {
            Poll::Ready(Some(Ok(_))) => this.watch.epoch.load(Relaxed).max(1),
            _ => 0,
        };
        this.waiting.store(since, Relaxed);
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let mut hint = self.body.size_hint();
        let rest = self.rest.len() as u64;
        if let Some(upper) = hint.upper() {
            hint.set_upper(upper.saturating_add(rest));
        }
        hint.set_lower(hint.lower().saturating_add(rest));
        hint
    }
}
