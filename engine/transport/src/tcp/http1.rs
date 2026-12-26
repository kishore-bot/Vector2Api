//! HTTP/1.1, and connections that leave HTTP for another protocol.

use std::convert::Infallible;
use std::net::IpAddr;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use http::{HeaderValue, Request, Response, StatusCode, header};
use hyper::body::Incoming;
use hyper::rt::{Read as _, Write as _};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_rustls::server::TlsStream;
use v2_security::edge::add_missing;

use super::body::TcpBody;
use super::io::{WriteDeadline, replay};
use super::{CONNECTION_LIFETIME, State};
use crate::h1_head::{read_head, rejection_bytes};
use crate::protocol::{ByteStream, Session, UpgradeProtocol};

/// An HTTP/1.1 connection answers this many requests, then says `Connection: close`.
const MAX_REQUESTS_PER_CONNECTION: u64 = 1_000;

/// A connection that a protocol takes over once the 101 answer is out.
struct Leaving {
    io: OnUpgrade,
    protocol: Arc<dyn UpgradeProtocol>,
    session: Session,
}

pub(super) async fn h1_connection(mut tls: TlsStream<TcpStream>, state: Arc<State>, peer: IpAddr) {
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
        let mut conn = pin!(conn);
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
    let Ok(leaving) = incoming.await else {
        return;
    };
    let Leaving {
        io,
        protocol,
        session,
    } = leaving;
    let Ok(Ok(io)) = timeout(limits.write_timeout, io).await else {
        return;
    };
    // A socket has no last message to wait for, so a stop ends it.
    tokio::select! {
        () = protocol.run(Box::new(Bare(io)), session) => {}
        () = state.stopped() => {}
    }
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
        Err(refusal) => refused(refusal),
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
    if state.upgrades.is_empty() {
        return Err(v2_core::Error::NotFound.into());
    }
    let io = hyper::upgrade::on(&mut request);
    let (head, _) = request.into_parts();
    let protocol = state
        .upgrades
        .iter()
        .find(|protocol| protocol.takes(&head))
        .ok_or(v2_core::Error::BadRequest)?;
    let headers = protocol.accept(&head)?;
    let session = Session::admit(
        state.service.clone(),
        &state.sessions,
        &state.limits,
        head.uri,
        head.headers,
        peer,
    )?;
    let protocol = protocol.clone();
    leaving
        .send(Leaving {
            io,
            protocol,
            session,
        })
        .map_err(|_| v2_core::Error::Internal)?;
    Ok(headers)
}

fn refused(response: v2_core::Response) -> Response<TcpBody> {
    let mut reply = Response::new(TcpBody::full(response.body));
    *reply.status_mut() = response.status;
    reply.headers_mut().extend(response.headers);
    reply
}

/// The connection without HTTP.
struct Bare(Upgraded);

impl ByteStream for Bare {
    fn poll_read(
        &mut self,
        cx: &mut Context<'_>,
        buffer: &mut [u8],
    ) -> Poll<std::io::Result<usize>> {
        let mut buffer = hyper::rt::ReadBuf::new(buffer);
        std::task::ready!(pin!(&mut self.0).poll_read(cx, buffer.unfilled()))?;
        Poll::Ready(Ok(buffer.filled().len()))
    }

    fn poll_write(&mut self, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        pin!(&mut self.0).poll_write(cx, bytes)
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        pin!(&mut self.0).poll_flush(cx)
    }

    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        pin!(&mut self.0).poll_shutdown(cx)
    }
}
