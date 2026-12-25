//! TLS listener for HTTP/1.1, HTTP/2, and WebSocket upgrades.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future as _;
use std::io::{self, Cursor, IoSlice};
use std::net::{IpAddr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use http::{HeaderValue, Request, Response, StatusCode, header};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::server::conn::{http1, http2};
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, Sleep, interval, sleep, timeout};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use v2_core::Service;
use v2_core::edge::add_missing;
use v2_core::route_limits::address_group;

use crate::GraphqlPlan;
use crate::grpc::GrpcPlan;
use crate::h1_head::{read_head, rejection_bytes};
use crate::session::{SessionRoute, Sessions};
use crate::tcp_request::{BodyFailure, TcpBody, TcpRequests};
use crate::{Limits, Report, Running, Stats, Tls, websocket};

const CONNECTION_LIFETIME: Duration = Duration::from_secs(15 * 60);
/// An HTTP/1.1 connection answers this many requests, then says `Connection: close`.
const MAX_REQUESTS_PER_CONNECTION: u64 = 1_000;
/// At most one refusal line per period, however many connections are refused.
const REFUSAL_LOG_PERIOD: Duration = Duration::from_secs(60);
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);
/// How long a stop waits for the first request of a connection that has sent none.
const STOP_GRACE: Duration = Duration::from_millis(250);
const H2_FRAME: u32 = 16 * 1024;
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

/// Owns the optional TCP listener and its connections.
///
/// `stop`, or dropping it, starts a drain: no new connection is accepted, and
/// open ones finish their current request and close, for at most `Limits::drain`.
/// The drain needs the runtime, so wait for `finished` before that ends.
pub struct TcpServer {
    state: Arc<State>,
    /// Dropping this wakes the accept loop and every connection.
    closing: Option<watch::Sender<()>>,
    task: JoinHandle<usize>,
    cut_off: Option<usize>,
}

/// The protocols permitted on an optional TLS TCP listener.
pub struct TcpOptions {
    pub http: bool,
    pub websocket_origins: Option<Vec<String>>,
    pub grpc: Option<GrpcPlan>,
    pub graphql: Option<GraphqlPlan>,
}

impl TcpServer {
    /// Bind the TLS listener before accepting requests or upgrades.
    pub async fn serve(
        addr: SocketAddr,
        tls: Tls,
        limits: Limits,
        service: Arc<dyn Service>,
        sessions: Arc<Sessions>,
        options: TcpOptions,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        Self::serve_on(listener, tls, limits, service, sessions, options)
    }

    /// Serve on a listener that is already bound.
    pub fn serve_on(
        listener: TcpListener,
        tls: Tls,
        limits: Limits,
        service: Arc<dyn Service>,
        sessions: Arc<Sessions>,
        options: TcpOptions,
    ) -> io::Result<Self> {
        let addr = listener.local_addr()?;
        let mut alpn = Vec::with_capacity(2);
        if options.http {
            alpn.push(b"h2".to_vec());
        }
        alpn.push(b"http/1.1".to_vec());
        let tls = TlsAcceptor::from(Arc::new(tls.into_rustls(alpn)?));
        let requests = options.http.then(|| {
            TcpRequests::new(service.clone(), limits.clone(), addr.port())
                .with_grpc(options.grpc)
                .with_graphql(options.graphql)
        });
        let (closing, stop) = watch::channel(());
        let state = Arc::new(State {
            tls,
            limits,
            service,
            sessions,
            origins: options.websocket_origins,
            requests,
            refused: AtomicU64::new(0),
            stop,
        });
        let task = tokio::spawn(serve(listener, state.clone()));
        Ok(Self {
            state,
            closing: Some(closing),
            task,
            cut_off: None,
        })
    }

    /// First call: accept nothing new and finish what is running. Second call:
    /// cut off what is left.
    pub fn stop(&mut self) {
        if self.closing.take().is_none() && self.cut_off.is_none() && !self.task.is_finished() {
            self.cut_off = Some(self.state.in_flight());
            self.task.abort();
        }
    }

    /// Waits until every connection has ended, after `stop`. Returns how many
    /// requests were cut off. Cancel safe.
    pub async fn finished(&mut self) -> usize {
        if let Some(cut_off) = self.cut_off {
            return cut_off;
        }
        let cut_off = (&mut self.task).await.unwrap_or(0);
        self.cut_off = Some(cut_off);
        cut_off
    }

    /// Reads request and connection counters, including after shutdown.
    pub fn stats_reader(&self) -> Arc<dyn Fn() -> Stats + Send + Sync> {
        let state = self.state.clone();
        Arc::new(move || {
            let mut stats = state.requests.as_ref().map_or(
                Stats {
                    in_flight: 0,
                    served: 0,
                    shed: 0,
                    cancelled: 0,
                    refused_connections: 0,
                },
                TcpRequests::stats,
            );
            stats.refused_connections = state.refused.load(Relaxed);
            stats
        })
    }
}

/// The HTTP/3 server and the optional TCP listener of one app. They stop
/// together, and `finished` waits for both.
pub struct Listeners {
    http3: Running,
    tcp: Option<TcpServer>,
    http3_cut_off: Option<usize>,
}

impl Listeners {
    pub fn new(http3: Running, tcp: Option<TcpServer>) -> Self {
        Self {
            http3,
            tcp,
            http3_cut_off: None,
        }
    }

    /// First call: take no new work and finish what is running. Second call:
    /// cut off what is left.
    pub fn stop(&mut self) {
        self.http3.stop();
        if let Some(tcp) = &mut self.tcp {
            tcp.stop();
        }
    }

    /// Waits until both have ended. Cancel safe.
    pub async fn finished(&mut self) -> io::Result<Report> {
        let http3 = match self.http3_cut_off {
            Some(cut_off) => cut_off,
            None => self.http3.finished().await?.cut_off,
        };
        self.http3_cut_off = Some(http3);
        let tcp = match &mut self.tcp {
            Some(tcp) => tcp.finished().await,
            None => 0,
        };
        Ok(Report {
            cut_off: http3 + tcp,
        })
    }
}

struct State {
    tls: TlsAcceptor,
    limits: Limits,
    service: Arc<dyn Service>,
    sessions: Arc<Sessions>,
    origins: Option<Vec<String>>,
    requests: Option<TcpRequests>,
    refused: AtomicU64,
    /// Ends (with an error from `changed`) when the `TcpServer` is dropped.
    stop: watch::Receiver<()>,
}

impl State {
    fn in_flight(&self) -> usize {
        self.requests
            .as_ref()
            .map_or(0, |requests| requests.stats().in_flight)
    }

    /// Ends `STOP_GRACE` after the drain starts.
    async fn stopped(&self) {
        let _ = self.stop.clone().changed().await;
        sleep(STOP_GRACE).await;
    }
}

/// Returns how many requests were cut off when the drain time ended.
async fn serve(listener: TcpListener, state: Arc<State>) -> usize {
    let mut connections = JoinSet::new();
    let mut addresses = HashMap::<IpAddr, usize>::new();
    let mut refusals = RefusalLog::default();
    let measure = state.requests.is_some()
        && (state.limits.max_memory.is_some() || state.service.pulse().is_some());
    let mut memory_tick = interval(Duration::from_millis(250));
    memory_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    if measure {
        sample_memory(&state);
    }
    let mut stop = state.stop.clone();
    loop {
        tokio::select! {
            accept = listener.accept() => {
                let Ok((socket, peer)) = accept else {
                    // Out of file descriptors, or an error of one pending
                    // connection. Neither ends the listener: wait a moment, so
                    // that a full descriptor table does not spin the thread.
                    sleep(ACCEPT_PAUSE).await;
                    continue;
                };
                let ip = address_group(peer.ip());
                if connections.len() >= state.limits.tcp_connections.min(state.limits.max_connections)
                    || addresses.get(&ip).copied().unwrap_or(0) >= state.limits.tcp_connections_per_address {
                    state.refused.fetch_add(1, Relaxed);
                    refusals.refused(&state.limits, Instant::now());
                    continue;
                }
                *addresses.entry(ip).or_default() += 1;
                // Send every answer at once. Otherwise the first answer waits about 40 ms
                // for the client to confirm the TLS session tickets.
                let _ = socket.set_nodelay(true);
                let state = state.clone();
                connections.spawn(async move {
                    let _ = AssertUnwindSafe(connection(socket, state, peer.ip())).catch_unwind().await;
                    ip
                });
            }
            Some(Ok(ip)) = connections.join_next() => {
                if let Some(open) = addresses.get_mut(&ip) {
                    *open -= 1;
                    if *open == 0 {
                        addresses.remove(&ip);
                    }
                }
            }
            _ = memory_tick.tick(), if measure => sample_memory(&state),
            _ = stop.changed() => break,
        }
    }
    // Stop accepting at once. Open connections get `drain` to finish their
    // current request; those left over are aborted when `connections` drops.
    drop(listener);
    let drained = timeout(state.limits.drain, async {
        while connections.join_next().await.is_some() {}
    })
    .await;
    drained.map_or_else(|_| state.in_flight(), |()| 0)
}

/// Counts refused connections and writes one line for each period, so a flood
/// of them does not flood the log. The metrics have the exact count.
#[derive(Default)]
struct RefusalLog {
    unlogged: u64,
    next: Option<Instant>,
}

impl RefusalLog {
    fn refused(&mut self, limits: &Limits, now: Instant) {
        self.unlogged += 1;
        if self.next.is_some_and(|next| now < next) {
            return;
        }
        eprintln!(
            "vector2: {} TCP connection(s) refused since the last line (tcp_connections {}, tcp_connections_per_address {})",
            self.unlogged, limits.tcp_connections, limits.tcp_connections_per_address,
        );
        self.unlogged = 0;
        self.next = Some(now + REFUSAL_LOG_PERIOD);
    }
}

fn sample_memory(state: &State) {
    if let Some(requests) = &state.requests {
        requests.set_memory_bytes(crate::http3::resident_memory());
    }
}

async fn connection(socket: TcpStream, state: Arc<State>, peer: IpAddr) {
    let limits = &state.limits;
    let tls = tokio::select! {
        tls = timeout(limits.handshake_timeout, state.tls.accept(socket)) => tls,
        () = state.stopped() => return,
    };
    let Ok(Ok(tls)) = tls else {
        return;
    };
    let _ = timeout(CONNECTION_LIFETIME, async {
        if tls.get_ref().1.alpn_protocol() == Some(b"h2") {
            h2_connection(tls, state, peer).await;
        } else {
            h1_connection(tls, state, peer).await;
        }
    })
    .await;
}

async fn h1_connection(mut tls: TlsStream<TcpStream>, state: Arc<State>, peer: IpAddr) {
    let limits = &state.limits;
    let max_head = usize::try_from(limits.max_header_bytes).unwrap_or(usize::MAX);
    let head = tokio::select! {
        head = timeout(limits.handshake_timeout, read_head(&mut tls, max_head)) => head,
        () = state.stopped() => return,
    };
    let prefix = match head {
        Ok(Ok(prefix)) => prefix,
        Ok(Err(refusal)) => {
            if let Some(reply) = rejection_bytes(refusal, |reply| match &state.requests {
                Some(requests) => requests.format_error(reply),
                None => reply,
            }) {
                let _ = timeout(limits.write_timeout, async {
                    tls.write_all(&reply).await?;
                    tls.shutdown().await
                })
                .await;
            }
            return;
        }
        Err(_) => return,
    };
    let (sender, incoming) = oneshot::channel();
    let sender = Arc::new(Mutex::new(Some(sender)));
    let served = Arc::new(AtomicU64::new(0));
    let service = service_fn({
        let (state, sender, served) = (state.clone(), sender.clone(), served.clone());
        move |request: Request<Incoming>| {
            let (state, sender, served) = (state.clone(), sender.clone(), served.clone());
            async move {
                let number = served.fetch_add(1, Relaxed) + 1;
                let mut reply = match &state.requests {
                    Some(requests) if !request.headers().contains_key(header::UPGRADE) => {
                        requests.respond(request, peer).await
                    }
                    _ => {
                        let upgrade = sender.lock().unwrap().take();
                        match upgrade {
                            Some(upgrade) => upgrade_answer(request, &state, upgrade, peer),
                            None => {
                                let mut reply = refused(v2_core::Error::BadRequest.into());
                                add_missing(reply.headers_mut(), state.service.default_headers());
                                reply
                            }
                        }
                    }
                };
                if number >= MAX_REQUESTS_PER_CONNECTION {
                    // Hyper closes the connection after this response.
                    reply
                        .headers_mut()
                        .insert(header::CONNECTION, HeaderValue::from_static("close"));
                }
                Ok::<_, Infallible>(reply)
            }
        }
    });
    // Between requests, the wait for the next request head is `idle_timeout`
    // (Hyper arms its header timer whenever it waits for a head). Zero turns
    // idle off, so the connection lives until `CONNECTION_LIFETIME`.
    let head_wait = match limits.idle_timeout {
        idle if idle.is_zero() => CONNECTION_LIFETIME,
        idle => idle,
    };
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(true)
        .timer(TokioTimer::new())
        .header_read_timeout(head_wait)
        .max_buf_size(max_head.max(8192));
    let io = replay(prefix, WriteDeadline::new(tls, limits.write_timeout));
    let outcome = {
        let conn = builder
            .serve_connection(TokioIo::new(io), service)
            .with_upgrades();
        let mut conn = std::pin::pin!(conn);
        let mut stop = state.stop.clone();
        let mut draining = false;
        loop {
            tokio::select! {
                result = conn.as_mut() => break result,
                // A drain lets the current request finish, then closes.
                _ = stop.changed(), if !draining => {
                    draining = true;
                    conn.as_mut().graceful_shutdown();
                }
            }
        }
    };
    if outcome.is_err() {
        return;
    }
    drop(sender);
    let Ok((upgraded, route)) = incoming.await else {
        return;
    };
    let Ok(Ok(io)) = timeout(limits.write_timeout, upgraded).await else {
        return;
    };
    // A socket has no last message to wait for, so a stop ends it.
    tokio::select! {
        _ = websocket::run(TokioIo::new(io), limits, |body| route.invoke(body, limits)) => {}
        () = state.stopped() => {}
    }
}

async fn h2_connection(mut tls: TlsStream<TcpStream>, state: Arc<State>, peer: IpAddr) {
    let limits = &state.limits;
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
    let half_idle = (limits.idle_timeout / 2).max(Duration::from_millis(1));
    let mut builder = http2::Builder::new(TokioExecutor::new());
    builder
        .timer(TokioTimer::new())
        .keep_alive_interval(half_idle)
        .keep_alive_timeout(half_idle)
        .adaptive_window(false)
        .max_concurrent_streams(limits.max_streams_per_connection.min(H2_STREAMS))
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
        move |request: Request<Incoming>| {
            let state = state.clone();
            let watch = watch.clone();
            async move {
                let waiting = watch.register();
                let requests = state.requests.as_ref().expect("HTTP/2 requires TCP HTTP");
                let reply = requests.respond(request, peer).await;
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
    // Zero turns the idle limit off, as it does for QUIC.
    let idle = Some(limits.idle_timeout).filter(|idle| !idle.is_zero());
    let period = (stall.min(idle.unwrap_or(stall)) / 4).max(Duration::from_millis(10));
    let mut check = interval(period);
    check.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut quiet_since = Instant::now();
    let mut closing = None;
    let mut stop = state.stop.clone();
    let mut draining = false;
    loop {
        tokio::select! {
            _ = conn.as_mut() => return,
            _ = stop.changed(), if !draining => {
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

/// `check_upgrade` with the headers that every answer gets.
fn upgrade_answer(
    request: Request<Incoming>,
    state: &State,
    upgraded: oneshot::Sender<(OnUpgrade, SessionRoute)>,
    peer: IpAddr,
) -> Response<TcpBody> {
    let mut reply = check_upgrade(request, state, upgraded, peer);
    add_missing(reply.headers_mut(), state.service.default_headers());
    reply
}

fn check_upgrade(
    mut request: Request<Incoming>,
    state: &State,
    upgraded: oneshot::Sender<(OnUpgrade, SessionRoute)>,
    peer: IpAddr,
) -> Response<TcpBody> {
    let Some(origins) = &state.origins else {
        return refused(v2_core::Error::NotFound.into());
    };
    let mut head = Request::new(());
    *head.method_mut() = request.method().clone();
    *head.version_mut() = request.version();
    *head.headers_mut() = request.headers().clone();
    let wire = match websocket::handshake(&head, origins) {
        Ok(wire) => wire,
        Err(status) => {
            let mut reply = refused(v2_core::Response::empty(status));
            if status == StatusCode::UPGRADE_REQUIRED {
                reply.headers_mut().insert(
                    http::header::SEC_WEBSOCKET_VERSION,
                    HeaderValue::from_static("13"),
                );
            }
            return reply;
        }
    };
    let route = match SessionRoute::admit(
        state.service.clone(),
        &state.sessions,
        request.uri().clone(),
        std::mem::take(head.headers_mut()),
        peer,
    ) {
        Ok(route) => route,
        Err(response) => return refused(response),
    };
    if upgraded
        .send((hyper::upgrade::on(&mut request), route))
        .is_err()
    {
        return refused(v2_core::Error::Internal.into());
    }
    wire.map(|()| TcpBody::full(Bytes::new()))
}

fn refused(response: v2_core::Response) -> Response<TcpBody> {
    let mut reply = Response::new(TcpBody::full(response.body));
    *reply.status_mut() = response.status;
    reply.headers_mut().extend(response.headers);
    reply
}

fn replay<T, P>(prefix: P, io: T) -> impl AsyncRead + AsyncWrite + Unpin
where
    T: AsyncRead + AsyncWrite + Unpin,
    P: AsRef<[u8]> + Unpin,
{
    let (reader, writer) = tokio::io::split(io);
    tokio::io::join(Cursor::new(prefix).chain(reader), writer)
}

/// Put a deadline on a write or flush stalled by the TCP peer.
struct WriteDeadline<T> {
    io: T,
    limit: Duration,
    stalled: Option<Pin<Box<Sleep>>>,
}

impl<T> WriteDeadline<T> {
    fn new(io: T, limit: Duration) -> Self {
        Self {
            io,
            limit,
            stalled: None,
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

impl<T: AsyncWrite + Unpin> AsyncWrite for WriteDeadline<T> {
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
        self.get_mut().write(cx, AsyncWrite::poll_shutdown)
    }
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn one_ipv6_network_counts_as_one_address() {
        let group = |text: &str| address_group(text.parse().unwrap()).to_string();
        assert_eq!(group("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::");
        assert_eq!(group("2001:db8:1:2:ffff:1:2:3"), "2001:db8:1:2::");
        assert_ne!(group("2001:db8:1:3::1"), group("2001:db8:1:2::1"));
        assert_eq!(group("::ffff:192.0.2.7"), "192.0.2.7");
        assert_eq!(group("192.0.2.7"), "192.0.2.7");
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
}
