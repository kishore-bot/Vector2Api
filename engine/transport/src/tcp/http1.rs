//! HTTP/1.1, and connections that leave HTTP for another protocol.

use std::convert::Infallible;
use std::net::IpAddr;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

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
use super::io::{WriteDeadline, replay};
use super::State;
use crate::h1_head::{read_head, rejection_bytes};
use crate::live::Opening;
use crate::websocket;

/// An HTTP/1.1 connection answers this many requests, then says `Connection: close`.
const MAX_REQUESTS_PER_CONNECTION: u64 = 1_000;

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
                let _ = timeout(limits.write_timeout, async {
                    tls.write_all(&reply).await?;
                    tls.shutdown().await
                })
                .await;
            }
            return None;
        }
        Err(_) => return None,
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
                if number >= MAX_REQUESTS_PER_CONNECTION
                    && reply.status() != StatusCode::SWITCHING_PROTOCOLS
                {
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
    let io = replay(prefix, WriteDeadline::new(tls, limits.write_timeout));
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
    leaving: oneshot::Sender<Leaving>,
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

type Headers = Vec<(header::HeaderName, HeaderValue)>;

fn upgrade(
    mut request: Request<Incoming>,
    state: &State,
    leaving: oneshot::Sender<Leaving>,
    peer: IpAddr,
) -> Result<Headers, v2_core::Response> {
    let io = hyper::upgrade::on(&mut request);
    let (head, _) = request.into_parts();
    let (headers, session) =
        websocket::open(&state.service, &state.sessions, &state.limits, head, peer)?;
    leaving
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
