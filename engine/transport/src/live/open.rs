//! From the opening request to the running session, for every transport.

use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::FutureExt;
use http::request::Parts;
use http::StatusCode;
use v2_core::{Error, Response};
use v2_runtime::{
    Call, Head, Reply, Service, SessionLimits, SessionLink, SessionRule, choose_protocol,
};

use super::drive::{Driven, drive};
use super::wire::Wire;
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

/// Checks the route, the caller and the website, chooses the protocol and takes
/// a seat of `max_live`. Gives the protocol that goes into the answer.
pub(crate) fn admit(
    service: &Arc<dyn Service>,
    sessions: &Arc<Sessions>,
    limits: &Limits,
    head: Parts,
    peer: IpAddr,
) -> Result<(Option<String>, Opening), Response> {
    let (mut call, rule) = catch_unwind(AssertUnwindSafe(|| {
        service.open_session(&view_of(&head, peer))
    }))
    .unwrap_or_else(|_| Err(Error::Internal.into()))?;
    let protocol = choose_protocol(&rule.protocols, &head.headers)
        .map_err(|_| Response::from(Error::BadRequest))?
        .map(str::to_owned);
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
    Ok((protocol, opening))
}

impl Opening {
    /// The largest message of the client.
    pub(crate) fn max_message(&self) -> usize {
        self.call.max_body.min(self.limits.max_body_bytes)
    }

    pub(crate) fn limits(&self) -> &Limits {
        &self.limits
    }
}

fn view_of(head: &Parts, peer: IpAddr) -> Head<'_> {
    view(&head.method, &head.uri, &head.headers, peer)
}

/// Runs the handler and the session, after the answer that accepts it is out.
pub(crate) async fn run(wire: impl Wire, opening: Opening, stop: impl Future<Output = ()>) {
    let Opening { mut call, rule, service, limits, head, peer, _seat } = opening;
    let send = SessionLimits {
        send_messages: limits.session_send_messages,
        send_bytes: limits.session_send_bytes,
    };
    let link = SessionLink::new(send);
    call.session = Some(link.clone());
    let known = call.identity.is_some() || call.caller.is_some();
    let max_message = call.max_body.min(limits.max_body_bytes);
    let session = Driven { link, rule, max_message, limits };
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
    drive(wire, session, work, allowed, stop).await;
}
