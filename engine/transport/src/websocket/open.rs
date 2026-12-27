//! The WebSocket handshake of a session, and its run after the 101 answer.

use std::net::IpAddr;
use std::sync::Arc;

use http::header::{SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE};
use http::request::Parts;
use http::{HeaderName, HeaderValue, StatusCode};
use tokio::io::{AsyncRead, AsyncWrite};
use v2_core::{Error, Response};
use v2_runtime::Service;

use super::handshake::handshake;
use super::token;
use super::wire::socket;
use crate::Limits;
use crate::live::{self, Opening};
use crate::session::Sessions;

/// Checks the handshake and admits the session. Gives the headers of the 101 answer.
pub(crate) fn open(
    service: &Arc<dyn Service>,
    sessions: &Arc<Sessions>,
    limits: &Limits,
    mut head: Parts,
    peer: IpAddr,
) -> Result<(Vec<(HeaderName, HeaderValue)>, Opening), Response> {
    if !service.has_sessions() {
        return Err(Error::NotFound.into());
    }
    let websocket = head.headers.get(UPGRADE).is_some_and(|value| {
        value.as_bytes().eq_ignore_ascii_case(b"websocket")
    });
    if !websocket {
        return Err(Error::BadRequest.into());
    }
    let mut headers = handshake(&head).map_err(|status| {
        let refusal = Response::empty(status);
        if status == StatusCode::UPGRADE_REQUIRED {
            refusal.header(SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"))
        } else {
            refusal
        }
    })?;
    // First, so that every check sees the token where it always is.
    let own = token::take(&mut head.headers).map_err(|_| Response::from(Error::BadRequest))?;
    let (protocol, opening) = live::admit(service, sessions, limits, head, peer)?;
    if let Some(name) = protocol.as_deref().or(own) {
        let name = HeaderValue::from_str(name).map_err(|_| Response::from(Error::Internal))?;
        headers.push((SEC_WEBSOCKET_PROTOCOL, name));
    }
    Ok((headers, opening))
}

/// Runs the handler and the session, after the 101 answer is out.
pub(crate) async fn serve<T>(io: T, opening: Opening, stop: impl Future<Output = ()> + Send)
where
    T: AsyncRead + AsyncWrite + Unpin + Send,
{
    let send_bytes = opening.limits().session_send_bytes;
    let wire = socket(io, opening.max_message(), send_bytes).await;
    live::run(wire, opening, stop).await;
}
