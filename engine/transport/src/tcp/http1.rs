//! HTTP/1.1, and connections that leave HTTP for another protocol.

use std::convert::Infallible;
use std::net::IpAddr;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use http::{HeaderValue, Request, Response, StatusCode, header};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use tokio_rustls::server::TlsStream;
use v2_security::edge::add_missing;

use super::body::TcpBody;
use super::io::{Linger, WriteDeadline, replay};
use super::State;
use crate::h1_head::{one_host, read_head, rejection_bytes};
use crate::live::Opening;
use crate::websocket::{self, has_token};

/// An HTTP/1.1 connection answers this many requests, then says `Connection: close`.
const MAX_REQUESTS_PER_CONNECTION: u64 = 1_000;

/// What one connection has answered.
#[derive(Default)]
struct Served {
    requests: AtomicU64,
    /// The last answer closes the connection, and the client may still be sending.
    early: Arc<AtomicBool>,
}

/// A connection that becomes a session once the 101 answer is out.
pub(super) struct Leaving {
    io: OnUpgrade,
    session: Opening,
}

pub(super) async fn h1_connection(
    mut tls: TlsStream<TcpStream>,
    state: Arc<State>,
    peer: IpAddr,
) -> Option<Leaving> {
    let limits = &state.limits;
    let max_head = usize::try_from(limits.max_header_bytes).unwrap_or(usize::MAX);
    let head = tokio::select! {
        head = timeout(limits.handshake_timeout, read_head(&mut tls, max_head)) => head,
        () = state.stopped() => return None,
    };
    let prefix = match head {
        Ok(Ok(prefix)) => prefix,
        Ok(Err(refusal)) => {
            if let Some(reply) = rejection_bytes(refusal, |reply| match &state.requests {
                Some(requests) => requests.format_error(reply),
                None => reply,
            }) {
                // The rest of the head is still on its way.
                let linger = Linger::new(Arc::new(AtomicBool::new(true)), limits);
                let mut io = WriteDeadline::new(tls, limits.write_timeout).lingering(linger);
                let _ = async {
                    io.write_all(&reply).await?;
                    io.shutdown().await
                }
                .await;
            }
            return None;
        }
        Err(_) => return None,
    };
    let (sender, incoming) = oneshot::channel();
    let sender = Arc::new(Mutex::new(Some(sender)));
    let served = Arc::new(Served::default());
    let linger = Linger::new(served.early.clone(), limits);
    let service = service_fn({
        let (state, sender, served) = (state.clone(), sender.clone(), served.clone());
        move |request: Request<Incoming>| {
            let (state, sender, served) = (state.clone(), sender.clone(), served.clone());
            async move {
                let number = served.requests.fetch_add(1, Relaxed) + 1;
                // The first request was checked on its bytes.
                if number > 1 && !one_host(request.version(), request.headers()) {
                    let mut reply = refused(state.service.format_error(v2_core::Error::BadRequest.into()));
                    add_missing(reply.headers_mut(), state.service.default_headers());
                    reply.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
                    served.early.store(true, Relaxed);
                    return Ok(reply);
                }
                let mut reply = match &state.requests {
                    // Another protocol, such as h2c, is only offered: the request is
                    // answered as it came (RFC 9110, section 7.8).
                    Some(requests) if !has_token(request.headers(), header::UPGRADE, "websocket") => {
                        requests.respond(request, peer).await
                    }
                    _ => upgrade_answer(request, &state, &sender, peer),
                };
                if number >= MAX_REQUESTS_PER_CONNECTION
                    && reply.status() != StatusCode::SWITCHING_PROTOCOLS
                {
                    // Hyper closes the connection after this response.
                    reply
                        .headers_mut()
                        .insert(header::CONNECTION, HeaderValue::from_static("close"));
                }
                if reply.headers().get(header::CONNECTION).is_some_and(|value| value == "close") {
                    served.early.store(true, Relaxed);
                }
                Ok::<_, Infallible>(reply)
            }
        }
    });
    // Between requests, the wait for the next request head is `idle_timeout`
    // (Hyper arms its header timer whenever it waits for a head). Zero turns
    // idle off, so the connection lives until `connection_lifetime`.
    let head_wait = match limits.idle_timeout {
        idle if idle.is_zero() => limits.connection_lifetime,
        idle => idle,
    };
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(true)
        .timer(TokioTimer::new())
        .header_read_timeout(head_wait)
        .max_buf_size(max_head.max(8192));
    let io = replay(prefix, WriteDeadline::new(tls, limits.write_timeout).lingering(linger));
    let outcome = {
        let conn = builder
            .serve_connection(TokioIo::new(io), service)
            .with_upgrades();
        let mut conn = pin!(conn);
        let mut stop = state.stop.clone();
        let mut draining = false;
        let mut lifetime = pin!(sleep(limits.connection_lifetime));
        loop {
            tokio::select! {
                result = conn.as_mut() => break result,
                // A drain lets the current request finish, then closes.
                _ = stop.changed(), if !draining => {
                    draining = true;
                    conn.as_mut().graceful_shutdown();
                }
                () = lifetime.as_mut(), if !draining => {
                    draining = true;
                    conn.as_mut().graceful_shutdown();
                }
            }
        }
    };
    if outcome.is_err() {
        return None;
    }
    drop(sender);
    incoming.await.ok()
}

/// Runs the session of a connection that has left HTTP.
pub(super) async fn live(leaving: Leaving, state: &State) {
    let Leaving { io, session } = leaving;
    let Ok(Ok(io)) = timeout(state.limits.write_timeout, io).await else {
        return;
    };
    let mut stop = state.stop.clone();
    // At once, without the grace of a first request: the client is told 1001.
    let stopped = async move {
        let _ = stop.changed().await;
    };
    websocket::serve(TokioIo::new(io), session, stopped).await;
}

/// The answer to an upgrade request, with the headers that every answer gets.
fn upgrade_answer(
    request: Request<Incoming>,
    state: &State,
    leaving: &Waiting,
    peer: IpAddr,
) -> Response<TcpBody> {
    let mut reply = match upgrade(request, state, leaving, peer) {
        Ok(headers) => refused(v2_core::Response {
            headers,
            ..v2_core::Response::empty(StatusCode::SWITCHING_PROTOCOLS)
        }),
        Err(refusal) => refused(state.service.format_error(refusal)),
    };
    add_missing(reply.headers_mut(), state.service.default_headers());
    reply
}

/// Where the connection goes when it leaves HTTP, once.
type Waiting = Mutex<Option<oneshot::Sender<Leaving>>>;

type Headers = Vec<(header::HeaderName, HeaderValue)>;

fn upgrade(
    mut request: Request<Incoming>,
    state: &State,
    leaving: &Waiting,
    peer: IpAddr,
) -> Result<Headers, v2_core::Response> {
    let io = hyper::upgrade::on(&mut request);
    let (head, _) = request.into_parts();
    let (headers, session) =
        websocket::open(&state.service, &state.sessions, &state.limits, head, peer)?;
    // Taken only now: after a refusal the client may try again on this connection.
    let leaving = leaving.lock().unwrap_or_else(PoisonError::into_inner).take();
    leaving
        .ok_or(v2_core::Error::BadRequest)?
        .send(Leaving { io, session })
        .map_err(|_| v2_core::Error::Internal)?;
    Ok(headers)
}

fn refused(response: v2_core::Response) -> Response<TcpBody> {
    let mut reply = Response::new(TcpBody::full(response.body));
    *reply.status_mut() = response.status;
    reply.headers_mut().extend(response.headers);
    reply
}
