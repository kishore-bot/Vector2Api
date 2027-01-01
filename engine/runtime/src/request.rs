//! A request before its body is read (`Head`), and after all checks (`Call`).

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use http::header::{AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION, SET_COOKIE};
use http::{HeaderMap, HeaderName, Method};
use v2_core::Response;
use v2_core::limits::Permit;
use v2_core::pulse::Trace;
use v2_schema::{Data, Value};
use v2_security::{Access, AdaptivePermit, BodyArrival, Caller, Identity};

use crate::idempotency::Keyed;
use crate::jar::Jar;
use crate::session::SessionLink;
use crate::way::Way;

/// Request line and headers, before any body is read.
#[derive(Clone, Copy)]
pub struct Head<'a> {
    pub method: &'a Method,
    pub path: &'a str,
    pub query: &'a str,
    pub headers: &'a HeaderMap,
    /// Socket peer. Forwarding headers do not affect caller admission.
    pub peer: Option<IpAddr>,
}

/// What a route accepts as a request body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyRule {
    /// Any body byte is a bad request.
    Forbidden,
    /// Up to the server's body limit.
    Allowed,
}

/// A rate check that is not done yet.
pub(crate) struct Waiting(pub(crate) v2_security::RateCheck);

impl std::fmt::Debug for Waiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waiting")
    }
}

/// A request that passed routing, auth and validation.
#[derive(Debug)]
pub struct Call {
    pub(crate) route: usize,
    pub body: BodyRule,
    pub caller: Option<Caller>,
    /// Owned claims when authentication uses a live identity provider.
    pub identity: Option<Arc<Identity>>,
    /// What the caller may do, when the routes use roles.
    pub access: Option<Access>,
    /// Query, header and cookie arguments in schema order.
    pub args: Vec<Data>,
    /// Who sent the request, for a route that asks: the peer, or what a trusted
    /// proxy said. Boxed, so other requests stay small.
    pub client: Option<Box<IpAddr>>,
    /// The resolved client address for every route, also one that does not
    /// ask for `client`. Anonymous session seats count per address.
    pub address: Option<IpAddr>,
    /// `If-None-Match`, kept for a route with an `ETag`.
    pub(crate) if_none_match: Option<Box<str>>,
    /// Values of the `{name}` path parts in order.
    pub path: Vec<Value>,
    /// The JSON body of a route with a body type.
    pub data: Option<Data>,
    /// The client asked for server-sent events.
    pub events: bool,
    /// `Last-Event-ID` of such a client that connects again. Boxed, so other
    /// requests stay small.
    pub last_event_id: Option<Box<str>>,
    /// A body in parts of this answer takes a seat of `max_live`.
    pub live_body: bool,
    /// Still served when the server has almost no room left.
    pub essential: bool,
    /// Places of the tenant, of the group and of the route. The transport takes
    /// them out and keeps them until the response has been sent.
    pub permits: [Option<Permit>; 3],
    /// Place in an adaptive route's gate, held until the response has been sent.
    pub adaptive_permit: Option<AdaptivePermit>,
    /// For such a route with `body_flow`: says when the body has arrived.
    pub body_arrived: Option<BodyArrival>,
    /// The count of the rate, when another computer has to say.
    pub(crate) rate_check: Option<Waiting>,
    /// The `Idempotency-Key` of a route that takes one, when it was sent.
    pub key: Option<Keyed>,
    /// Trace context supplied by the transport when Pulse is enabled.
    pub trace: Option<Arc<Trace>>,
    /// Parent for spans in the operation.
    pub endpoint: Option<u16>,
    /// The request parts, only for a route that set `request`.
    pub request: Option<Box<RawRequest>>,
    /// How many module calls lead to this request. A module call starts one more.
    pub depth: u8,
    /// Set for a module call: it ends when the request that asks ends.
    pub until: Option<Instant>,
    /// The most body bytes the route takes. The transport also has its own limit.
    pub max_body: usize,
    /// The 422 of a route that words refused requests itself.
    pub(crate) refusal: Option<Box<Response>>,
    /// The session cookies, for a route that takes them.
    pub jar: Option<Arc<Jar>>,
    /// Set by the transport that opened a session: the handler talks through it.
    pub session: Option<Arc<SessionLink>>,
    /// The thumbprint of the key that the request proved (DPoP, RFC 9449), for
    /// a module that binds tokens to it.
    pub proven: Option<Box<str>>,
    /// In dev, for a caller who asks: what the request passed.
    pub way: Option<Arc<Way>>,
    /// The same until `App::run` takes it, which puts it into the answer.
    pub(crate) told: Option<Arc<Way>>,
}

/// The request as a route with `request` set receives it. `App::run` fills in
/// the body, which it has.
pub struct RawRequest {
    pub method: Method,
    pub path: Box<str>,
    pub query: Box<str>,
    pub headers: HeaderMap,
    pub body: Bytes,
    /// The route reads its body in pieces: the transport does not read it first.
    pub flow: bool,
    /// The pieces, set by the transport for such a route.
    pub pieces: Option<crate::BodyPieces>,
    /// The decoded `{name}` and `{name:*}` values, in order. Empty when the route has none.
    pub params: Vec<Box<str>>,
}

/// Without the headers that carry a credential, the query and the body.
impl fmt::Debug for RawRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let proof = HeaderName::from_static("dpop");
        let secret = [AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION, SET_COOKIE, proof];
        let headers: Vec<_> = self
            .headers
            .iter()
            .filter(|(name, _)| !secret.contains(name))
            .collect();
        f.debug_struct("RawRequest")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("headers", &headers)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    #[test]
    fn no_token_or_cookie_is_in_the_debug_text() {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret-1"));
        headers.insert(COOKIE, HeaderValue::from_static("__Host-a=secret-2"));
        headers.insert("x-shown", HeaderValue::from_static("yes"));
        let raw = RawRequest {
            method: Method::GET,
            path: "/a".into(),
            query: "code=secret-3".into(),
            headers,
            body: Bytes::from_static(b"secret-4"),
            flow: false,
            pieces: None,
            params: Vec::new(),
        };
        let text = format!("{raw:?}");
        assert!(text.contains("x-shown") && !text.contains("secret"), "{text}");
    }
}
