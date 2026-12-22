//! Dedicated TLS listener for WebSocket upgrades.

use std::collections::HashMap;
use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use http::{HeaderValue, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use v2_core::Service;

use crate::session::{SessionRoute, Sessions};
use crate::{Limits, Tls, websocket};

/// Owns a WebSocket listener and its connections.
pub struct WebSockets(JoinHandle<()>);

impl WebSockets {
    /// Bind a TLS listener before accepting upgrades.
    pub async fn serve(
        addr: SocketAddr,
        tls: Tls,
        limits: Limits,
        service: Arc<dyn Service>,
        sessions: Arc<Sessions>,
        origins: Vec<String>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let tls = TlsAcceptor::from(Arc::new(tls.into_rustls(vec![b"http/1.1".to_vec()])?));
        let state = Arc::new(State {
            tls,
            limits,
            service,
            sessions,
            origins,
        });
        Ok(Self(tokio::spawn(serve(listener, state))))
    }
}

impl Drop for WebSockets {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct State {
    tls: TlsAcceptor,
    limits: Limits,
    service: Arc<dyn Service>,
    sessions: Arc<Sessions>,
    origins: Vec<String>,
}

async fn serve(listener: TcpListener, state: Arc<State>) {
    let mut connections = JoinSet::new();
    let mut addresses = HashMap::<IpAddr, usize>::new();
    loop {
        tokio::select! {
            accept = listener.accept() => {
                let Ok((socket, peer)) = accept else { break };
                let ip = peer.ip();
                if connections.len() >= state.limits.max_connections.min(256)
                    || addresses.get(&ip).copied().unwrap_or(0) >= 32 {
                    continue;
                }
                *addresses.entry(ip).or_default() += 1;
                let state = state.clone();
                connections.spawn(async move {
                    let _ = AssertUnwindSafe(connection(socket, state)).catch_unwind().await;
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
        }
    }
}

async fn connection(socket: TcpStream, state: Arc<State>) {
    let limits = &state.limits;
    let Ok(Ok(tls)) = timeout(limits.handshake_timeout, state.tls.accept(socket)).await else {
        return;
    };
    let (sender, incoming) = oneshot::channel();
    let sender = Mutex::new(Some(sender));
    let service = service_fn(|req| {
        let reply = match sender.lock().unwrap().take() {
            Some(upgrade) => check(req, &state, upgrade),
            None => refused(v2_core::Error::BadRequest.into()),
        };
        std::future::ready(Ok::<_, Infallible>(reply))
    });
    let mut builder = http1::Builder::new();
    builder
        .keep_alive(false)
        .timer(TokioTimer::new())
        .header_read_timeout(limits.handshake_timeout)
        .max_buf_size((limits.max_header_bytes as usize).max(8192));
    let conn = builder
        .serve_connection(TokioIo::new(tls), service)
        .with_upgrades();
    if !matches!(
        timeout(limits.handshake_timeout + limits.write_timeout, conn).await,
        Ok(Ok(()))
    ) {
        return;
    }
    drop(sender);
    let Ok((upgraded, route)) = incoming.await else {
        return;
    };
    let Ok(Ok(io)) = timeout(limits.write_timeout, upgraded).await else {
        return;
    };
    let _ = timeout(
        Duration::from_secs(15 * 60),
        websocket::run(TokioIo::new(io), limits, |body| route.invoke(body, limits)),
    )
    .await;
}

fn check(
    mut request: Request<Incoming>,
    state: &State,
    upgraded: oneshot::Sender<(OnUpgrade, SessionRoute)>,
) -> Response<Full<Bytes>> {
    let mut head = Request::new(());
    *head.method_mut() = request.method().clone();
    *head.version_mut() = request.version();
    *head.headers_mut() = request.headers().clone();
    let wire = match websocket::handshake(&head, &state.origins) {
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
    let header_size: usize = request
        .headers()
        .iter()
        .map(|(name, value)| name.as_str().len() + value.as_bytes().len() + 4)
        .sum();
    if header_size as u64 > state.limits.max_header_bytes {
        return refused(v2_core::Response::empty(
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
        ));
    }
    let route = match SessionRoute::admit(
        state.service.clone(),
        &state.sessions,
        request.uri().clone(),
        std::mem::take(head.headers_mut()),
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
    wire.map(|()| Full::new(Bytes::new()))
}

fn refused(response: v2_core::Response) -> Response<Full<Bytes>> {
    let mut reply = Response::new(Full::new(response.body));
    *reply.status_mut() = response.status;
    reply.headers_mut().extend(response.headers);
    reply
}
