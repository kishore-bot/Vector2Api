//! Shared operation dispatcher for upgraded transports.

use std::collections::HashMap;
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use bytes::{BufMut, Bytes, BytesMut};
use futures_util::FutureExt;
use http::header::{ACCEPT, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use tokio::time::timeout;
use v2_core::limits::Permit;
use v2_core::pulse::{Outcome, Pulse, Request, Span, SpanKind, Trace};
use v2_core::{Error, Parts, Response};
use v2_runtime::{BodyRule, Call, Head, Reply, Service};
use v2_security::{AdaptivePermit, address_group};

use crate::Limits;

#[derive(Clone, Hash, PartialEq, Eq)]
enum Owner {
    /// A call with no address at all.
    Public,
    Fixed(u32),
    Named(String),
    /// An identity that counts by an account of its own.
    Account([u8; 32]),
    /// An anonymous client, by its address. An IPv6 /64 is one client.
    Address(IpAddr),
}

#[derive(Default)]
struct Counts {
    total: usize,
    tenants: HashMap<Owner, usize>,
    callers: HashMap<(Owner, Owner), usize>,
}

/// Bounded session admission for one worker.
pub struct Sessions {
    counts: Mutex<Counts>,
    total: usize,
    tenant: usize,
    caller: usize,
}

impl Default for Sessions {
    fn default() -> Self {
        Self::of(&Limits::default())
    }
}

impl Sessions {
    /// Seats for live connections: `max_live` in all, a quarter of them for one
    /// tenant, and a sixteenth for one caller.
    #[must_use]
    pub fn of(limits: &Limits) -> Self {
        let total = limits.max_live;
        Self::with_limits(total, total.div_ceil(4), total.div_ceil(16))
    }

    pub(crate) fn with_limits(total: usize, tenant: usize, caller: usize) -> Self {
        Self {
            counts: Mutex::default(),
            total,
            tenant,
            caller,
        }
    }

    pub(crate) fn enter(self: &Arc<Self>, call: &Call) -> Result<Seat, Response> {
        self.claim(call).take()
    }

    /// Who `call` counts for. The seat is taken later, when the answer turns out
    /// to be a live one.
    pub(crate) fn claim(self: &Arc<Self>, call: &Call) -> Claim {
        let (tenant, caller) = match (call.caller, &call.identity) {
            (Some(caller), _) => (Owner::Fixed(caller.tenant), Owner::Fixed(caller.id)),
            (_, Some(identity)) => (
                Owner::Named(identity.tenant.clone()),
                match identity.account() {
                    // A token of its own account, such as a fixed one without a user.
                    Some(account) => Owner::Account(*account),
                    None => Owner::Named(identity.user_id.clone()),
                },
            ),
            _ => match call.address {
                Some(address) => {
                    let owner = Owner::Address(address_group(address));
                    (owner.clone(), owner)
                }
                None => (Owner::Public, Owner::Public),
            },
        };
        Claim {
            sessions: self.clone(),
            owners: (tenant, caller),
        }
    }
}

/// A seat that may be taken for one client.
pub(crate) struct Claim {
    sessions: Arc<Sessions>,
    owners: (Owner, Owner),
}

impl Claim {
    /// Takes the seat: 503 when all are taken, 429 when the client has its share.
    pub(crate) fn take(self) -> Result<Seat, Response> {
        let Claim { sessions, owners } = self;
        let tenant = &owners.0;
        let mut counts = sessions.counts.lock().unwrap();
        if counts.total == sessions.total {
            return Err(Error::Busy.into());
        }
        if counts.tenants.get(tenant).copied().unwrap_or(0) == sessions.tenant
            || counts.callers.get(&owners).copied().unwrap_or(0) == sessions.caller
        {
            return Err(Error::TooMany.into());
        }
        counts.total += 1;
        *counts.tenants.entry(tenant.clone()).or_default() += 1;
        *counts.callers.entry(owners.clone()).or_default() += 1;
        drop(counts);
        Ok(Seat { sessions, owners })
    }
}

pub(crate) struct Seat {
    sessions: Arc<Sessions>,
    owners: (Owner, Owner),
}

impl Drop for Seat {
    fn drop(&mut self) {
        fn decrement<K: Eq + std::hash::Hash>(items: &mut HashMap<K, usize>, key: &K) {
            if let Some(seats) = items.get_mut(key) {
                *seats -= 1;
                if *seats == 0 {
                    items.remove(key);
                }
            }
        }
        let mut counts = self.sessions.counts.lock().unwrap();
        counts.total -= 1;
        decrement(&mut counts.callers, &self.owners);
        decrement(&mut counts.tenants, &self.owners.0);
    }
}

/// One live connection of an admitted client. Each message runs the route once.
pub struct Session {
    limits: Limits,
    service: Arc<dyn Service>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    peer: IpAddr,
    _seat: Seat,
}

impl Session {
    /// Checks the opening request and takes a seat. `vector-method` names the
    /// method of the route, and GET is the default.
    pub fn admit(
        service: Arc<dyn Service>,
        sessions: &Arc<Sessions>,
        limits: &Limits,
        uri: Uri,
        mut headers: HeaderMap,
        peer: IpAddr,
    ) -> Result<Self, Response> {
        let mut methods = headers.get_all("vector-method").iter();
        let method = match (methods.next(), methods.next()) {
            (None, _) => Method::GET,
            (Some(value), None) if value.as_bytes() == b"POST" => Method::POST,
            (Some(value), None) if value.as_bytes() == b"GET" => Method::GET,
            (Some(value), None) if value.as_bytes() == b"QUERY" => Method::QUERY,
            (Some(value), None) if value.as_bytes() == b"PUT" => Method::PUT,
            (Some(value), None) if value.as_bytes() == b"PATCH" => Method::PATCH,
            (Some(value), None) if value.as_bytes() == b"DELETE" => Method::DELETE,
            _ => return Err(Error::WrongMethod.into()),
        };
        headers.remove(ACCEPT);
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let head = view(&method, &uri, &headers, peer);
        let call = catch_unwind(AssertUnwindSafe(|| service.check_session(&head)))
            .unwrap_or_else(|_| Err(Error::Internal.into()))?;
        let seat = sessions.enter(&call)?;
        Ok(Self {
            limits: limits.clone(),
            service,
            method,
            uri,
            headers,
            peer,
            _seat: seat,
        })
    }

    /// A safe read: GET, or QUERY with its query in the body (RFC 10008).
    pub fn is_query(&self) -> bool {
        matches!(self.method, Method::GET | Method::QUERY)
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Runs the route for one message, with its own admission and record.
    pub async fn invoke(&self, body: Bytes) -> SessionReply {
        let limits = &self.limits;
        let mut record = self.service.pulse().map(Pulse::start);
        let trace = record.as_ref().map(|record| record.trace().clone());
        let mut permits = [None, None, None];
        let mut adaptive_permit = None;
        let mut endpoint = None;
        let response = match check(
            &self.service,
            &view(&self.method, &self.uri, &self.headers, self.peer),
            trace.as_ref(),
        ) {
            Err(refusal) => refusal,
            Ok(mut call) => {
                permits = std::mem::take(&mut call.permits);
                adaptive_permit = call.adaptive_permit.take();
                if body.len() > limits.max_body_bytes.min(call.max_body) {
                    Error::BodyTooLarge.into()
                } else if call.body == BodyRule::Forbidden && !body.is_empty() {
                    Error::BadRequest.into()
                } else {
                    endpoint = trace
                        .as_ref()
                        .map(|trace| trace.span(SpanKind::Endpoint, None));
                    call.endpoint = endpoint.as_ref().and_then(Span::id);
                    match catch_unwind(AssertUnwindSafe(|| self.service.run(call, body))) {
                        Err(_) => Error::Internal.into(),
                        Ok(Reply::Now(response)) => response,
                        Ok(Reply::Later(work)) => match timeout(
                            limits.request_deadline,
                            AssertUnwindSafe(work).catch_unwind(),
                        )
                        .await
                        {
                            Ok(Ok(response)) => response,
                            Ok(Err(_)) => Error::Internal.into(),
                            Err(_) => Error::Deadline.into(),
                        },
                    }
                }
            }
        };
        if let Some(record) = &mut record {
            record.response_status(response.status.as_u16());
        }
        let writing = trace
            .as_ref()
            .map(|trace| trace.span(SpanKind::Response, None));
        SessionReply {
            status: response.status,
            body: response.body,
            parts: response.parts,
            writing,
            endpoint,
            record,
            _permits: permits,
            _adaptive_permit: adaptive_permit,
        }
    }
}

pub(crate) fn view<'a>(method: &'a Method, uri: &'a Uri, headers: &'a HeaderMap, peer: IpAddr) -> Head<'a> {
    Head {
        method,
        path: uri.path(),
        query: uri.query().unwrap_or(""),
        headers,
        peer: Some(peer),
    }
}

fn check(
    service: &Arc<dyn Service>,
    head: &Head<'_>,
    trace: Option<&Arc<Trace>>,
) -> Result<Call, Response> {
    catch_unwind(AssertUnwindSafe(|| match trace {
        None => service.admit(head),
        Some(trace) => {
            let span = trace.span(SpanKind::Admission, None);
            service.admit_traced(head, trace, span.id())
        }
    }))
    .unwrap_or_else(|_| Err(Error::Internal.into()))
}

/// The answer to one message. Holds the places of the call until it is dropped.
pub struct SessionReply {
    pub status: StatusCode,
    pub body: Bytes,
    pub parts: Option<Parts>,
    writing: Option<Span>,
    endpoint: Option<Span>,
    record: Option<Request>,
    _permits: [Option<Permit>; 3],
    _adaptive_permit: Option<AdaptivePermit>,
}

impl SessionReply {
    /// Call it once the whole answer is sent.
    pub fn complete(&mut self) {
        self.writing.take();
        self.endpoint.take();
        let outcome = match self.status {
            StatusCode::GATEWAY_TIMEOUT => Outcome::Deadline,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => Outcome::Overload,
            error if error.is_client_error() || error.is_server_error() => Outcome::Error,
            _ => Outcome::Completed,
        };
        if let Some(record) = self.record.take() {
            record.finish(Some(self.status.as_u16()), outcome);
        }
    }
}

/// A message to the client: the status in two bytes, then the body.
pub fn frame(status: u16, body: Bytes) -> Bytes {
    let mut message = BytesMut::with_capacity(2 + body.len());
    message.put_u16(status);
    message.extend_from_slice(&body);
    message.freeze()
}

#[cfg(test)]
mod tests {
    use v2_runtime::{App, Route};
    use v2_security::{Network, Proxies};

    use super::*;

    fn service(proxies: Option<Proxies>) -> Arc<dyn Service> {
        let route = Route::new(Method::GET, "/events", |_, _| {
            Reply::Now(Response::json(b"[]".to_vec()))
        })
        .streams(true);
        let app = App::new(vec![route]).unwrap();
        Arc::new(match proxies {
            Some(proxies) => app.with_proxies(proxies),
            None => app,
        })
    }

    /// The session of one client, held for as long as the returned value lives.
    fn admit(
        service: &Arc<dyn Service>,
        sessions: &Arc<Sessions>,
        peer: &str,
        forwarded: Option<&str>,
    ) -> Option<Session> {
        let mut headers = HeaderMap::new();
        if let Some(value) = forwarded {
            headers.insert("x-forwarded-for", value.parse().unwrap());
        }
        Session::admit(
            service.clone(),
            sessions,
            &Limits::default(),
            Uri::from_static("/events"),
            headers,
            peer.parse().unwrap(),
        )
        .ok()
    }

    #[test]
    fn anonymous_seats_count_per_address() {
        let service = service(None);
        let sessions = Arc::new(Sessions::with_limits(64, 16, 4));
        let held: Vec<_> = (0..4)
            .map(|_| admit(&service, &sessions, "203.0.113.1", None).unwrap())
            .collect();
        assert!(admit(&service, &sessions, "203.0.113.1", None).is_none());
        assert!(admit(&service, &sessions, "203.0.113.2", None).is_some());
        drop(held);
    }

    #[test]
    fn ipv6_seats_count_per_slash_64() {
        let service = service(None);
        let sessions = Arc::new(Sessions::with_limits(64, 16, 4));
        let held: Vec<_> = [
            "2001:db8:0:1::1",
            "2001:db8:0:1::2",
            "2001:db8:0:1:ffff::3",
            "2001:db8:0:1::4",
        ]
        .iter()
        .map(|peer| admit(&service, &sessions, peer, None).unwrap())
        .collect();
        assert!(admit(&service, &sessions, "2001:db8:0:1:5::9", None).is_none());
        assert!(admit(&service, &sessions, "2001:db8:0:2::1", None).is_some());
        drop(held);
    }

    #[test]
    fn a_trusted_proxy_seats_each_client_it_forwards_for() {
        let trusted = vec![Network::parse("10.0.0.0/8").unwrap()];
        let proxies = Proxies::new(trusted, "x-forwarded-for").unwrap();
        let service = service(Some(proxies));
        let sessions = Arc::new(Sessions::with_limits(64, 16, 4));
        let held: Vec<_> = (0..4)
            .map(|_| admit(&service, &sessions, "10.0.0.9", Some("198.51.100.1")).unwrap())
            .collect();
        assert!(admit(&service, &sessions, "10.0.0.9", Some("198.51.100.1")).is_none());
        assert!(admit(&service, &sessions, "10.0.0.9", Some("198.51.100.2")).is_some());
        drop(held);
    }
}
