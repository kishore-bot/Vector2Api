//! WebTransport over HTTP/3, for the session routes of the app. An extended
//! CONNECT opens a session with the checks of a WebSocket; who may open and how
//! it ends are in `live`. A connection carries one session, and after it no
//! request any more.

mod codec;
mod wire;

use std::net::IpAddr;
use std::sync::Arc;

use bytes::Bytes;
use h3::ext::Protocol;
use h3::server::RequestStream;
use http::header::HOST;
use http::{HeaderValue, Method, Request, Response, StatusCode};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use v2_security::edge::push_missing;

pub(crate) use wire::refuse;

use self::wire::Channel;
use crate::http3::{BidiStream, DataStream, reached};
use crate::live;
use crate::session::Sessions;
use crate::{Limits, Phase};

type Connect = RequestStream<BidiStream<Bytes>, Bytes>;

/// How a request of a connection takes it over for a session: it hands the
/// connection loop a place for the stream that the client opens.
#[derive(Clone)]
pub(crate) struct Takeover {
    pub(crate) ask: mpsc::Sender<oneshot::Sender<DataStream>>,
    pub(crate) phase: watch::Receiver<Phase>,
}

/// Whether a request asks for a WebTransport session.
pub(crate) fn asks(head: &Request<()>) -> bool {
    head.method() == Method::CONNECT
        && head.extensions().get::<Protocol>() == Some(&Protocol::WEB_TRANSPORT)
}

/// What the request needs of its server.
pub(crate) struct Server<'a> {
    pub service: &'a Arc<dyn v2_runtime::Service>,
    pub sessions: &'a Arc<Sessions>,
    pub limits: &'a Limits,
}

/// Admits the session and runs it until it ends. Gives the status of the answer
/// to the CONNECT.
pub(crate) async fn serve(
    head: Request<()>,
    mut connect: Connect,
    server: Server<'_>,
    peer: IpAddr,
    takeover: Takeover,
) -> StatusCode {
    let (mut parts, ()) = head.into_parts();
    // A session route is a `GET`, whatever opens it.
    parts.method = Method::GET;
    // HTTP/3 names the server in `:authority`. The origin check reads `Host`, so
    // a page of this server is known as such.
    if let Some(Ok(host)) = parts.uri.authority().map(|name| HeaderValue::from_str(name.as_str())) {
        parts.headers.insert(HOST, host);
    }
    let admitted = live::admit(server.service, server.sessions, server.limits, parts, peer);
    let (_, opening) = match admitted {
        Ok(admitted) => admitted,
        Err(refusal) => return reject(connect, refusal, &server).await,
    };
    let (give, arriving) = oneshot::channel();
    if takeover.ask.try_send(give).is_err() {
        return reject(connect, v2_core::Error::Busy.into(), &server).await;
    }
    let mut accepted = v2_core::Response::empty(StatusCode::OK).header(
        http::HeaderName::from_static("sec-webtransport-http3-draft"),
        HeaderValue::from_static("draft02"),
    );
    push_missing(&mut accepted.headers, server.service.default_headers());
    let mut response = Response::new(());
    response.headers_mut().extend(accepted.headers);
    let session = connect.id().into_inner();
    let sent = timeout(server.limits.write_timeout, connect.send_response(response)).await;
    if !matches!(sent, Ok(Ok(()))) {
        return StatusCode::OK;
    }
    let patience = server.limits.write_timeout.min(live::PATIENCE) / 2;
    let wire = Channel::new(connect, session, arriving, opening.max_message(), patience);
    let mut phase = takeover.phase.clone();
    live::run(wire, opening, async move { reached(&mut phase, Phase::Drain).await }).await;
    StatusCode::OK
}

async fn reject(mut connect: Connect, refusal: v2_core::Response, server: &Server<'_>) -> StatusCode {
    let mut refusal = server.service.format_error(refusal);
    push_missing(&mut refusal.headers, server.service.default_headers());
    let status = refusal.status;
    let mut response = Response::new(());
    *response.status_mut() = status;
    response.headers_mut().extend(refusal.headers);
    let answer = async {
        connect.send_response(response).await?;
        if !refusal.body.is_empty() {
            connect.send_data(refusal.body).await?;
        }
        connect.finish().await
    };
    let _ = timeout(server.limits.write_timeout, answer).await;
    status
}
