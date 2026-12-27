//! From the opening request to the running session.

use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::FutureExt;
use http::header::UPGRADE;
use http::request::Parts;
use http::{HeaderName, HeaderValue, StatusCode};
use tokio::io::{AsyncRead, AsyncWrite};
use v2_core::{Error, Response};
use v2_runtime::{Call, Head, Reply, Service, SessionLimits, SessionLink, SessionRule};

use super::drive::{Driven, drive};
use super::handshake::handshake;
use crate::Limits;
use crate::session::{Seat, Sessions, view};

/// A session that was admitted and waits for its 101 answer to be sent.
pub(crate) struct Opening {
    call: Call,
    rule: Arc<SessionRule>,
    service: Arc<dyn Service>,
    limits: Limits,
    head: Parts,
    peer: IpAddr,
    _seat: Seat,
}

/// Checks the handshake, the route, the caller and the website, and takes a
/// seat of `max_live`. Gives the headers of the 101 answer.
pub(crate) fn open(
    service: &Arc<dyn Service>,
    sessions: &Arc<Sessions>,
    limits: &Limits,
    head: Parts,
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
    let headers = handshake(&head).map_err(|status| {
        let refusal = Response::empty(status);
        if status == StatusCode::UPGRADE_REQUIRED {
            refusal.header(
                http::header::SEC_WEBSOCKET_VERSION,
                HeaderValue::from_static("13"),
            )
        } else {
            refusal
        }
    })?;
    let (mut call, rule) = catch_unwind(AssertUnwindSafe(|| {
        service.open_session(&view_of(&head, peer))
    }))
    .unwrap_or_else(|_| Err(Error::Internal.into()))?;
    let seat = sessions.enter(&call)?;
    // The seat counts a session. The places of a request are given back now.
    drop((std::mem::take(&mut call.permits), call.adaptive_permit.take()));
    let opening = Opening {
        call,
        rule,
        service: service.clone(),
        limits: limits.clone(),
        head,
        peer,
        _seat: seat,
    };
    Ok((headers, opening))
}

fn view_of(head: &Parts, peer: IpAddr) -> Head<'_> {
    view(&head.method, &head.uri, &head.headers, peer)
}

/// Runs the handler and the session, after the 101 answer is out.
pub(crate) async fn serve<T>(io: T, opening: Opening, stop: impl Future<Output = ()>)
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let Opening { mut call, rule, service, limits, head, peer, _seat } = opening;
    let send = SessionLimits {
        send_messages: limits.session_send_messages,
        send_bytes: limits.session_send_bytes,
    };
    let link = SessionLink::new(send);
    call.session = Some(link.clone());
    let known = call.identity.is_some() || call.caller.is_some();
    let max_message = call.max_body.min(limits.max_body_bytes);
    let session = Driven { link, rule, max_message, send_bytes: send.send_bytes, limits };
    let work = async {
        match catch_unwind(AssertUnwindSafe(|| service.run(call, Bytes::new()))) {
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Ok(Reply::Now(response)) => response.status,
            Ok(Reply::Later(work)) => AssertUnwindSafe(work)
                .catch_unwind()
                .await
                .map_or(StatusCode::INTERNAL_SERVER_ERROR, |response| response.status),
        }
    };
    let allowed = || {
        catch_unwind(AssertUnwindSafe(|| service.still_allowed(&view_of(&head, peer), known)))
            .unwrap_or_else(|_| Err(Error::Internal.into()))
            .map_err(|refusal| refusal.status)
    };
    drive(io, session, work, allowed, stop).await;
}
