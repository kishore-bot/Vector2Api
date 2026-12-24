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
use v2_core::route_limits::AdaptivePermit;
use v2_core::{BodyRule, Call, Error, Head, Parts, Reply, Response, Service};

use crate::Limits;

#[derive(Clone, Hash, PartialEq, Eq)]
enum Owner {
    Public,
    Fixed(u32),
    Named(String),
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
        Self::with_limits(64, 16, 4)
    }
}

impl Sessions {
    pub(crate) fn with_limits(total: usize, tenant: usize, caller: usize) -> Self {
        Self {
            counts: Mutex::default(),
            total,
            tenant,
            caller,
        }
    }

    pub(crate) fn enter(self: &Arc<Self>, call: &Call) -> Result<Seat, Response> {
        let (tenant, caller) = match (call.caller, &call.identity) {
            (Some(caller), _) => (Owner::Fixed(caller.tenant), Owner::Fixed(caller.id)),
            (_, Some(identity)) => (
                Owner::Named(identity.tenant.clone()),
                Owner::Named(identity.user_id.clone()),
            ),
            _ => (Owner::Public, Owner::Public),
        };
        let owners = (tenant.clone(), caller);
        let mut counts = self.counts.lock().unwrap();
        if counts.total == self.total {
            return Err(Error::Busy.into());
        }
        if counts.tenants.get(&tenant).copied().unwrap_or(0) == self.tenant
            || counts.callers.get(&owners).copied().unwrap_or(0) == self.caller
        {
            return Err(Error::TooMany.into());
        }
        counts.total += 1;
        *counts.tenants.entry(tenant).or_default() += 1;
        *counts.callers.entry(owners.clone()).or_default() += 1;
        Ok(Seat {
            sessions: self.clone(),
            owners,
        })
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

pub(crate) struct SessionRoute {
    service: Arc<dyn Service>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    peer: IpAddr,
    _seat: Seat,
}

impl SessionRoute {
    pub(crate) fn admit(
        service: Arc<dyn Service>,
        sessions: &Arc<Sessions>,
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
            service,
            method,
            uri,
            headers,
            peer,
            _seat: seat,
        })
    }

    /// A safe read: GET, or QUERY with its query in the body (RFC 10008).
    pub(crate) fn is_query(&self) -> bool {
        matches!(self.method, Method::GET | Method::QUERY)
    }

    pub(crate) async fn invoke(&self, body: Bytes, limits: &Limits) -> SessionReply {
        let mut record = self.service.pulse().map(Pulse::start);
        let trace = record.as_ref().map(|record| record.trace().clone());
        let mut permits = [None, None];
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
                if body.len() > limits.max_body_bytes {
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

fn view<'a>(method: &'a Method, uri: &'a Uri, headers: &'a HeaderMap, peer: IpAddr) -> Head<'a> {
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

pub(crate) struct SessionReply {
    pub(crate) status: StatusCode,
    pub(crate) body: Bytes,
    pub(crate) parts: Option<Parts>,
    writing: Option<Span>,
    endpoint: Option<Span>,
    record: Option<Request>,
    _permits: [Option<Permit>; 2],
    _adaptive_permit: Option<AdaptivePermit>,
}

impl SessionReply {
    pub(crate) fn complete(&mut self) {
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

pub(crate) fn frame(status: u16, body: Bytes) -> Bytes {
    let mut message = BytesMut::with_capacity(2 + body.len());
    message.put_u16(status);
    message.extend_from_slice(&body);
    message.freeze()
}
