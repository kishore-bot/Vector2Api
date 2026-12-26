//! HTTP/3 server: admission, deadlines, cancellation and graceful stop.

use std::future::pending;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use futures_util::FutureExt;
use h3::error::{Code, StreamError};
use h3::server::{RequestResolver, RequestStream};
use http::header::CONTENT_LENGTH;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use quinn::{Endpoint, EndpointConfig, Incoming, TokioRuntime, VarInt};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout, timeout_at};
use v2_core::profile::{self, Checkpoint};
use v2_core::pulse::{Outcome, Pulse, SpanKind};
use v2_core::{Error, Parts, Response};
use v2_runtime::{BodyRule, Head, Reply, Service};
use v2_security::edge::push_missing;

use crate::addresses::{AddressSeat, OpenAddresses};
use crate::group::{Seat, SeatIds};
use crate::quic::{
    BidiStream, ClientGone, Connection, HEAD_READ, HeadBudget, LastAccepted, STREAM_ENDED,
};
use crate::session::Sessions;
use crate::{Limits, Phase, Report, Running, Stats, Tls, Transport};

/// HTTP/3 over QUIC. There is no TCP fallback: when UDP is blocked, clients
/// get a timeout instead of a silent downgrade.
pub struct Http3 {
    pub listen: Listen,
    pub tls: Tls,
    pub limits: Limits,
}

/// Where a server receives its packets.
#[derive(Debug)]
pub enum Listen {
    /// Port 0 picks a free one.
    On(SocketAddr),
    /// One of the sockets from `open_group`, in its order.
    Shared(UdpSocket, Seat),
}

impl Transport for Http3 {
    fn serve(self, service: Arc<dyn Service>) -> io::Result<Running> {
        let Self {
            listen,
            tls,
            limits,
        } = self;
        let mut endpoint = EndpointConfig::new(Arc::new(tls.reset_key()));
        let mut config = quinn::ServerConfig::with_crypto(tls.into_quic()?);
        config.transport_config(Arc::new(quic_settings(&limits)?));
        let socket = match listen {
            Listen::On(addr) => bind(addr, false)?,
            Listen::Shared(socket, seat) => {
                endpoint.cid_generator(move || Box::new(SeatIds(seat)));
                socket
            }
        };
        let endpoint = Arc::new(Endpoint::new(
            endpoint,
            Some(config),
            socket,
            Arc::new(TokioRuntime),
        )?);
        let addr = endpoint.local_addr()?;
        let pulse = service.pulse().cloned();
        let shared = Arc::new(Shared {
            service,
            pulse,
            limits,
            event_sessions: OnceLock::new(),
            in_flight: AtomicUsize::new(0),
            served: AtomicU64::new(0),
            shed: AtomicU64::new(0),
            cancelled: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            memory_full: AtomicBool::new(false),
            memory_bytes: AtomicU64::new(0),
        });
        if shared.limits.max_memory.is_some() || shared.pulse.is_some() {
            shared.check_memory();
            tokio::spawn(watch_memory(Arc::downgrade(&shared)));
        }
        let (phase, watcher) = watch::channel(Phase::Run);
        let for_stats = shared.clone();
        Ok(Running {
            addr,
            phase,
            stats: Arc::new(move || for_stats.stats()),
            endpoint: Arc::downgrade(&endpoint),
            task: tokio::spawn(run(endpoint, shared, watcher)),
        })
    }
}

/// The limits of a QUIC connection, also for a protocol with its own listener.
pub fn quic_settings(limits: &Limits) -> io::Result<quinn::TransportConfig> {
    let mut quic = quinn::TransportConfig::default();
    quic.max_concurrent_bidi_streams(limits.max_streams_per_connection.into())
        // HTTP/3 clients need three: control and two QPACK streams.
        .max_concurrent_uni_streams(8u32.into())
        // Upper bounds for the memory that one client can make us hold.
        .stream_receive_window((256u32 * 1024).into())
        .receive_window((1024u32 * 1024).into())
        .send_window(1024 * 1024)
        .max_idle_timeout(Some(
            limits.idle_timeout.try_into().map_err(io::Error::other)?,
        ));
    Ok(quic)
}

/// `shared` lets other sockets of this user open the same port.
pub fn bind(addr: SocketAddr, shared: bool) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    // Larger buffers absorb bursts. Linux lowers the value to its own limit.
    socket.set_recv_buffer_size(4 << 20)?;
    socket.set_send_buffer_size(4 << 20)?;
    #[cfg(unix)]
    socket.set_reuse_port(shared)?;
    #[cfg(not(unix))]
    if shared {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "several processes on one UDP port need Linux or another Unix",
        ));
    }
    socket
        .bind(&addr.into())
        .map_err(|e| io::Error::new(e.kind(), format!("cannot listen on UDP {addr}: {e}")))?;
    Ok(socket.into())
}

struct Shared {
    service: Arc<dyn Service>,
    pulse: Option<Arc<Pulse>>,
    limits: Limits,
    event_sessions: OnceLock<Arc<Sessions>>,
    in_flight: AtomicUsize,
    served: AtomicU64,
    shed: AtomicU64,
    cancelled: AtomicU64,
    refused: AtomicU64,
    memory_full: AtomicBool,
    memory_bytes: AtomicU64,
}

impl Shared {
    fn stats(&self) -> Stats {
        Stats {
            in_flight: self.in_flight.load(Relaxed),
            served: self.served.load(Relaxed),
            shed: self.shed.load(Relaxed),
            cancelled: self.cancelled.load(Relaxed),
            refused_connections: self.refused.load(Relaxed),
        }
    }

    /// Takes a place for one request, or `None` when the server is full.
    fn enter(&self) -> Option<Place<'_>> {
        if self.in_flight.fetch_add(1, Relaxed) >= self.limits.max_inflight {
            self.in_flight.fetch_sub(1, Relaxed);
            self.shed.fetch_add(1, Relaxed);
            return None;
        }
        Some(Place {
            shared: self,
            end: End::Cancelled,
        })
    }

    /// Whether ordinary work must be refused, so that essential work has room.
    fn is_tight(&self) -> bool {
        let max = self.limits.max_inflight;
        self.memory_full.load(Relaxed) || self.in_flight.load(Relaxed) > max - max / 16
    }

    fn check_memory(&self) {
        // An unreadable file must not stop the service.
        let memory = resident_memory();
        let full = memory
            .zip(self.limits.max_memory)
            .is_some_and(|(used, max)| used > max);
        self.memory_full.store(full, Relaxed);
        self.memory_bytes.store(memory.unwrap_or(0), Relaxed);
    }
}

/// Ends with the server.
async fn watch_memory(shared: Weak<Shared>) {
    loop {
        sleep(Duration::from_millis(250)).await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        shared.check_memory();
    }
}

/// Memory of this process in RAM, in bytes.
pub(crate) fn resident_memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kib * 1024)
}

/// How a request ended.
enum End {
    Served,
    /// Refused because of a limit.
    Shed,
    Cancelled,
}

/// One admitted request. Given back on drop, also when the task is aborted.
struct Place<'a> {
    shared: &'a Shared,
    end: End,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.shared.in_flight.fetch_sub(1, Relaxed);
        let counter = match self.end {
            End::Served => &self.shared.served,
            End::Shed => &self.shared.shed,
            End::Cancelled => &self.shared.cancelled,
        };
        counter.fetch_add(1, Relaxed);
    }
}

/// Waits until the server is in `wanted` or a later phase.
async fn reached(phase: &mut watch::Receiver<Phase>, wanted: Phase) {
    if phase.wait_for(|now| *now >= wanted).await.is_err() && wanted == Phase::Stop {
        // `Running` was dropped. That asks for a graceful stop, not a hard one.
        pending::<()>().await;
    }
}

async fn run(
    endpoint: Arc<Endpoint>,
    shared: Arc<Shared>,
    mut phase: watch::Receiver<Phase>,
) -> Report {
    let mut connections = JoinSet::new();
    let addresses = Arc::new(OpenAddresses::default());
    loop {
        tokio::select! {
            () = reached(&mut phase, Phase::Drain) => break,
            Some(incoming) = endpoint.accept() => {
                let open = connections.len();
                let max = shared.limits.max_connections;
                let peer = incoming.remote_address().ip();
                // As over TCP: a trusted proxy carries many users, so only the total limit applies.
                let limit = if shared.service.trusts_proxy(peer) {
                    usize::MAX
                } else {
                    shared.limits.tcp_connections_per_address
                };
                let held = addresses.held(peer);
                let seat = if open < max { addresses.open(peer, limit) } else { None };
                match seat {
                    None => {
                        shared.refused.fetch_add(1, Relaxed);
                        incoming.refuse();
                    }
                    // Makes the client repeat its request from the same
                    // address, so forged addresses cannot fill the server. It
                    // applies when the server is half full, or when this
                    // address already holds half its own limit.
                    Some(_) if (open >= max / 2 || held >= limit / 2) && incoming.may_retry() => {
                        let _ = incoming.retry();
                    }
                    Some(seat) => {
                        connections.spawn(connection(incoming, shared.clone(), phase.clone(), seat));
                    }
                }
            }
            Some(_) = connections.join_next() => {}
        }
    }
    let give_up = sleep(shared.limits.drain);
    tokio::pin!(give_up);
    let cut_off = loop {
        tokio::select! {
            ended = connections.join_next() => if ended.is_none() {
                break 0;
            },
            Some(incoming) = endpoint.accept() => incoming.refuse(),
            () = &mut give_up => break shared.in_flight.load(Relaxed),
            () = reached(&mut phase, Phase::Stop) => break shared.in_flight.load(Relaxed),
        }
    };
    endpoint.close(close_code(), b"server stopped");
    connections.shutdown().await;
    // Gives the close message time to leave. Clients that miss it time out.
    let _ = timeout(Duration::from_secs(1), endpoint.wait_idle()).await;
    Report { cut_off }
}

fn close_code() -> VarInt {
    VarInt::from_u64(Code::H3_NO_ERROR.value()).expect("a small constant")
}

async fn connection(
    incoming: Incoming,
    shared: Arc<Shared>,
    mut phase: watch::Receiver<Phase>,
    _seat: AddressSeat,
) {
    let limits = &shared.limits;
    let last = LastAccepted::default();
    let setup = async {
        let quic = incoming.await.ok()?;
        let h3 = h3::server::builder()
            .max_field_section_size(limits.max_header_bytes)
            .send_grease(false)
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
    // QUIC pings reset the QUIC idle timer, so they could hold a connection
    // without requests forever. Zero turns this off, as it does for QUIC.
    let idle = Some(limits.idle_timeout).filter(|idle| !idle.is_zero());
    let mut quiet_since = Instant::now();
    loop {
        // Time for the last response to arrive before the connection closes.
        let quiet = Duration::from_millis(100) + 4 * quic.rtt();
        let idle_end = idle.map(|idle| quiet_since + idle);
        tokio::select! {
            accepted = h3.accept() => match accepted {
                Ok(Some(resolver)) => {
                    let (gone, head) = last.take().unzip();
                    requests.spawn(request(resolver, gone, head, shared.clone(), quic.remote_address().ip()));
                }
                // The client said goodbye and has all its answers.
                Ok(None) => {
                    let _ = timeout(quiet, quic.closed()).await;
                    break;
                }
                Err(_) => break,
            },
            Some(_) = requests.join_next() => {
                if requests.is_empty() {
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
            () = sleep(quiet), if draining && requests.is_empty() => break,
        }
    }
    quic.close(close_code(), b"");
}

type Stream = RequestStream<BidiStream<Bytes>, Bytes>;

/// What a request stream may deliver before its head is read: the head as
/// QPACK may send it in the worst case, and room for small unknown frames.
fn head_bytes(limits: &Limits) -> usize {
    usize::try_from(limits.max_header_bytes)
        .unwrap_or(usize::MAX)
        .saturating_mul(4)
        .saturating_add(4096)
}

#[cold]
#[inline(never)]
fn sample_request() {
    profile::checkpoint(Checkpoint::Http3);
    // Keep this frame on the stack during capture, even if request is inlined.
    // The sampler can change the flag, so read it afterwards to prevent a tail call.
    std::hint::black_box(profile::is_sampling());
}

async fn request(
    resolver: RequestResolver<Connection, Bytes>,
    gone: Option<ClientGone>,
    head_budget: Option<HeadBudget>,
    shared: Arc<Shared>,
    peer: IpAddr,
) {
    if profile::is_sampling() {
        sample_request();
    }
    let limits = &shared.limits;
    let deadline = Instant::now() + limits.request_deadline;
    let mut record = shared.pulse.as_ref().map(Pulse::start);
    // On bad or oversized headers h3 has already answered or reset the stream.
    let (head, mut stream) = match timeout_at(deadline, resolver.resolve_request()).await {
        Ok(Ok(resolved)) => {
            if let Some(budget) = &head_budget
                && budget.load(Relaxed) != STREAM_ENDED
            {
                budget.store(HEAD_READ, Relaxed);
            }
            resolved
        }
        failed => {
            if let Some(record) = record {
                let outcome = if failed.is_err() {
                    Outcome::Deadline
                } else {
                    Outcome::Error
                };
                record.finish(None, outcome);
            }
            return;
        }
    };
    let place = shared.enter();
    if let Some(record) = &mut record {
        let rss = shared.memory_bytes.load(Relaxed);
        record.resources((rss != 0).then_some(rss), shared.in_flight.load(Relaxed));
    }
    let Some(mut place) = place else {
        let mut busy = shared.service.format_error(Error::Busy.into());
        push_missing(&mut busy.headers, shared.service.default_headers());
        let writing = record.as_mut().map(|record| {
            record.response_status(StatusCode::SERVICE_UNAVAILABLE.as_u16());
            record.trace().span(SpanKind::Response, None)
        });
        send(&mut stream, head.method(), busy, limits.write_timeout).await;
        stream.stop_sending(Code::H3_NO_ERROR);
        drop(writing);
        if let Some(record) = record {
            record.finish(
                Some(StatusCode::SERVICE_UNAVAILABLE.as_u16()),
                Outcome::Overload,
            );
        }
        return;
    };
    let uri = head.uri();
    let view = Head {
        method: head.method(),
        path: uri.path(),
        query: uri.query().unwrap_or(""),
        headers: head.headers(),
        peer: Some(peer),
    };
    let mut body_read = false;
    let mut shed = false;
    let mut timed_out = false;
    // Held until the response has been sent.
    let mut permits = Default::default();
    let mut adaptive_permit = None;
    let mut gone = client_gone(gone);
    let trace = record.as_ref().map(|record| record.trace());
    let mut endpoint = None;
    let mut event_seat = None;
    let admitted = catch_unwind(AssertUnwindSafe(|| match trace {
        None => shared.service.admit(&view),
        Some(trace) => {
            let admission = trace.span(SpanKind::Admission, None);
            shared.service.admit_traced(&view, trace, admission.id())
        }
    }));
    let admitted = admitted.map(|result| {
        result.and_then(|call| {
            if call.events {
                let sessions = shared
                    .event_sessions
                    .get_or_init(|| Arc::new(Sessions::of(&shared.limits)));
                event_seat = Some(sessions.enter(&call)?);
            }
            Ok(call)
        })
    });
    let mut response = match admitted {
        Err(_) => Error::Internal.into(),
        Ok(Err(refusal)) => {
            shed = matches!(
                refusal.status,
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS
            );
            refusal
        }
        Ok(Ok(call)) if !call.essential && shared.is_tight() => {
            shed = true;
            Error::Busy.into()
        }
        Ok(Ok(mut call)) => {
            permits = std::mem::take(&mut call.permits);
            adaptive_permit = call.adaptive_permit.take();
            let read = {
                let _body = trace.map(|trace| trace.span(SpanKind::Body, None));
                let read = read_body(
                    &mut stream,
                    head_budget.as_ref(),
                    head.headers(),
                    call.body,
                    limits.max_body_bytes,
                );
                timeout_at(deadline, read).await
            };
            match read {
                Err(_) => {
                    timed_out = true;
                    Error::SlowRequest.into()
                }
                Ok(Err(BodyError::Gone)) => return,
                Ok(Err(BodyError::Refuse(error))) => error.into(),
                Ok(Ok(body)) => {
                    body_read = true;
                    endpoint = trace.map(|trace| trace.span(SpanKind::Endpoint, None));
                    call.endpoint = endpoint.as_ref().and_then(|span| span.id());
                    let reply = catch_unwind(AssertUnwindSafe(|| shared.service.run(call, body)));
                    match reply {
                        Err(_) => Error::Internal.into(),
                        Ok(Reply::Now(response)) => response,
                        Ok(Reply::Later(work)) => tokio::select! {
                            biased;
                            done = AssertUnwindSafe(work).catch_unwind() => {
                                done.unwrap_or_else(|_| Error::Internal.into())
                            }
                            () = &mut gone => return,
                            () = sleep_until(deadline) => {
                                timed_out = true;
                                Error::Deadline.into()
                            }
                        },
                    }
                }
            }
        }
    };
    if response.status.is_client_error() || response.status.is_server_error() {
        response = shared.service.format_error(response);
    }
    push_missing(&mut response.headers, shared.service.default_headers());
    let response_span = trace.map(|trace| trace.span(SpanKind::Response, None));
    let status = response.status;
    if let Some(record) = &mut record {
        record.response_status(status.as_u16());
    }
    let parts = response
        .parts
        .take()
        .filter(|_| head.method() != Method::HEAD);
    if parts.is_none() {
        drop(endpoint.take());
    }
    let written = match parts {
        None => {
            WriteEnd::sent(send(&mut stream, head.method(), response, limits.write_timeout).await)
        }
        Some(parts)
            if response.headers.iter().any(|(name, value)| {
                name == http::header::CONTENT_TYPE && value == "text/event-stream"
            }) =>
        {
            match timeout(
                Duration::from_secs(3600),
                send_parts(&mut stream, response, parts, gone, limits),
            )
            .await
            {
                Ok(written) => written,
                Err(_) => {
                    timed_out = true;
                    stream.stop_stream(Code::H3_REQUEST_CANCELLED);
                    WriteEnd::Cancelled
                }
            }
        }
        Some(parts) => send_parts(&mut stream, response, parts, gone, limits).await,
    };
    drop(permits);
    drop(adaptive_permit);
    drop(event_seat);
    place.end = match (shed, written == WriteEnd::Sent) {
        (true, _) => End::Shed,
        (false, true) => End::Served,
        (false, false) => End::Cancelled,
    };
    if !body_read {
        // Tells the client to stop uploading. The answer is already complete.
        stream.stop_sending(Code::H3_NO_ERROR);
    }
    drop(response_span);
    drop(endpoint);
    if let Some(record) = record {
        let outcome = if shed {
            Outcome::Overload
        } else if timed_out {
            Outcome::Deadline
        } else if written == WriteEnd::Cancelled {
            Outcome::Cancelled
        } else if written == WriteEnd::Failed
            || status.is_client_error()
            || status.is_server_error()
        {
            Outcome::Error
        } else {
            Outcome::Completed
        };
        record.finish(Some(status.as_u16()), outcome);
    }
}

fn client_gone(gone: Option<ClientGone>) -> ClientGone {
    gone.unwrap_or_else(|| Box::pin(pending()))
}

enum BodyError {
    /// The client reset the stream or disconnected.
    Gone,
    Refuse(Error),
}

/// The most empty DATA frames, and trailers, in one body.
const MOST_EMPTY_PARTS: u32 = 1000;

async fn read_body(
    stream: &mut Stream,
    state: Option<&HeadBudget>,
    headers: &HeaderMap,
    rule: BodyRule,
    max: usize,
) -> Result<Bytes, BodyError> {
    let bad = BodyError::Refuse(Error::BadRequest);
    let max = match rule {
        BodyRule::Forbidden => 0,
        BodyRule::Allowed => max,
    };
    let too_large = || match rule {
        BodyRule::Forbidden => BodyError::Refuse(Error::BadRequest),
        BodyRule::Allowed => BodyError::Refuse(Error::BodyTooLarge),
    };
    let Ok(declared) = content_length(headers) else {
        return Err(bad);
    };
    if declared.is_some_and(|n| n > max as u64) {
        return Err(too_large());
    }
    let mut first = Bytes::new();
    let mut many = BytesMut::new();
    let mut empty = 0;
    let mut went_on = false;
    loop {
        let Some(mut chunk) = stream.recv_data().await.map_err(|_| BodyError::Gone)? else {
            // h3 0.0.9 also says None for an empty DATA frame and for trailers.
            // Only the end of the stream ends the body.
            if state.is_none_or(|state| state.load(Relaxed) == STREAM_ENDED) {
                break;
            }
            empty += 1;
            if empty > MOST_EMPTY_PARTS {
                return Err(bad);
            }
            continue;
        };
        went_on |= empty > 0;
        let size = chunk.remaining();
        if first.len() + many.len() + size > max {
            return Err(too_large());
        }
        if !many.is_empty() {
            many.extend_from_slice(&chunk.copy_to_bytes(size));
        } else if first.is_empty() {
            // No copy for the common case of one chunk.
            first = chunk.copy_to_bytes(size);
        } else {
            many.extend_from_slice(&first);
            many.extend_from_slice(&chunk.copy_to_bytes(size));
            first.clear();
        }
    }
    // Data after trailers is not allowed. h3 does not say which None was the
    // trailers, so a body with an empty part before them is refused too.
    if went_on && !matches!(stream.recv_trailers().await, Ok(None)) {
        return Err(bad);
    }
    let body = if many.is_empty() {
        first
    } else {
        many.freeze()
    };
    if declared.is_some_and(|n| n != body.len() as u64) {
        return Err(bad);
    }
    Ok(body)
}

/// Refuses repeated or malformed values (RFC 9110, section 8.6).
fn content_length(headers: &HeaderMap) -> Result<Option<u64>, ()> {
    let mut values = headers.get_all(CONTENT_LENGTH).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let text = value.to_str().map_err(|_| ())?;
    if values.next().is_some() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    text.parse().map(Some).map_err(|_| ())
}

/// Sends a full response. Returns false when the client did not take it.
async fn send(
    stream: &mut Stream,
    method: &Method,
    mut response: Response,
    limit: Duration,
) -> bool {
    // An answer to HEAD never has a body (RFC 9110, section 9.3.2). It says the
    // length the GET answer has instead (section 8.6), unless the route set one.
    let body = if method == Method::HEAD {
        if !response.body.is_empty()
            && !response
                .headers
                .iter()
                .any(|(name, _)| *name == CONTENT_LENGTH)
        {
            let length = HeaderValue::from(response.body.len());
            response.headers.push((CONTENT_LENGTH, length));
        }
        Bytes::new()
    } else {
        response.body
    };
    let head = head_of(response.status, response.headers);
    match timeout(limit, write(stream, head, body)).await {
        Ok(sent) => sent.is_ok(),
        Err(_) => {
            stream.stop_stream(Code::H3_REQUEST_CANCELLED);
            false
        }
    }
}

fn head_of(status: StatusCode, headers: Vec<(HeaderName, HeaderValue)>) -> http::Response<()> {
    let mut head = http::Response::new(());
    *head.status_mut() = status;
    for (name, value) in headers {
        head.headers_mut().append(name, value);
    }
    head
}

#[derive(PartialEq, Eq)]
enum WriteEnd {
    Sent,
    Cancelled,
    Failed,
}

impl WriteEnd {
    fn sent(sent: bool) -> Self {
        if sent { Self::Sent } else { Self::Cancelled }
    }
}

/// Sends a response whose body has no known end. The request deadline does not
/// apply. Every single write still has to finish in time.
async fn send_parts(
    stream: &mut Stream,
    response: Response,
    mut parts: Parts,
    mut gone: ClientGone,
    limits: &Limits,
) -> WriteEnd {
    let limit = limits.write_timeout;
    let head = head_of(response.status, response.headers);
    let mut sent = timeout(limit, stream.send_response(head)).await;
    // Well before the idle timeout would close a quiet connection.
    let quiet = limits.idle_timeout / 3;
    while matches!(sent, Ok(Ok(()))) {
        let part = tokio::select! {
            biased;
            () = &mut gone => return WriteEnd::Cancelled,
            part = AssertUnwindSafe(parts.next()).catch_unwind() => part,
            () = sleep(quiet), if !parts.quiet.is_empty() => Ok(Some(Ok(parts.quiet.clone()))),
        };
        match part {
            // An empty DATA frame looks like the end to clients built on h3.
            Ok(Some(Ok(part))) if part.is_empty() => {}
            Ok(Some(Ok(part))) => sent = timeout(limit, stream.send_data(part)).await,
            Ok(None) => {
                return WriteEnd::sent(matches!(timeout(limit, stream.finish()).await, Ok(Ok(()))));
            }
            Ok(Some(Err(_))) | Err(_) => {
                // Never a normal end: the client must see that something is missing.
                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                return WriteEnd::Failed;
            }
        }
    }
    stream.stop_stream(Code::H3_REQUEST_CANCELLED);
    WriteEnd::Cancelled
}

async fn write(
    stream: &mut Stream,
    head: http::Response<()>,
    body: Bytes,
) -> Result<(), StreamError> {
    stream.send_response(head).await?;
    if !body.is_empty() {
        stream.send_data(body).await?;
    }
    stream.finish().await
}
