//! The checks before a request runs, in this order: path (404), method (405),
//! credentials (401), permission (403), places (429, 503), values (400), body
//! type (415), rate (429).

use std::fmt::Write as _;
use std::net::IpAddr;
use std::sync::Arc;

use bytes::Bytes;
use http::StatusCode;
use http::{HeaderMap, Method};
use http::header::{ALLOW, CONTENT_TYPE};
use v2_core::error::{invalid, too_many};
use v2_core::limits::Permit;
use v2_core::pulse::{SpanKind, Trace};
use v2_core::{Error, Response, etag};
use v2_router::{Origin, QuerySchema};
use v2_schema::{Data, Fault, MAX_PROBLEMS, Place, Problem, Value};
use v2_security::{Access, AdaptivePermit, Caller, Identity, RateCheck, RateRefusal, cookie_value};

use crate::app::App;
use crate::grant::Grant;
use crate::jar::Jar;
use crate::idempotency::{Keyed, idempotency_key};
use crate::media::{accept_query, is_json, wants_events};
use crate::request::{Call, Head, RawRequest, Waiting};
use crate::route::{Bearer, Route};
use crate::way::step_of_values;

impl App {
    pub(crate) fn admit_head(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        // Before routing: a preflight has no token and runs nothing.
        if let Some(answer) = self.preflight(head.method, head.headers) {
            return Err(answer);
        }
        let way = self.way_of(head);
        let stopped = |step: fn(&Response) -> &'static str, refusal: Response| match &way {
            Some(way) => way.stopped(step(&refusal), refusal),
            None => refusal,
        };
        let (index, path) = self.find_route(head, trace).map_err(|mut refusal| {
            refusal.refusal = self.unrouted;
            stopped(|_| "route", refusal)
        })?;
        if let Some(way) = &way {
            way.passed("route", &*self.routes[index].path);
        }
        let refused = |mut refusal: Response| {
            refusal.refusal = self.routes[index].refusal;
            refusal
        };
        let grant = self.grant(index, head, trace, admission, false);
        let grant = grant.map_err(|refusal| match &way {
            Some(way) => way.not_let_in(&self.routes[index], refused(refusal)),
            None => refused(refusal),
        })?;
        if let Some(way) = &way {
            way.known(&self.routes[index], &grant);
        }
        let call = self.values(grant, path, head, trace, admission);
        let mut call = call.map_err(|refusal| stopped(step_of_values, refused(refusal)))?;
        (call.way, call.told) = (way.clone(), way);
        Ok(call)
    }

    /// The route of a head, and its path values. A HEAD is answered by the GET route.
    fn find_route(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
    ) -> Result<(usize, Vec<Box<str>>), Response> {
        if let Some(trace) = trace {
            self.note_request(trace, head);
        }
        let (methods, path) = self
            .router
            .find(head.path)
            .ok_or_else(|| Response::from(Error::NotFound))?;
        // HEAD is answered by the GET route. Transports drop the body, so only a
        // miss on HEAD pays for the second lookup.
        let index = methods
            .find(head.method)
            .or_else(|| {
                if *head.method == Method::HEAD {
                    methods.find(&Method::GET)
                } else {
                    None
                }
            })
            .ok_or_else(|| Response::from(Error::WrongMethod).header(ALLOW, methods.allow()))?;
        if let Some(trace) = trace {
            trace.matched(index);
        }
        Ok((index, path))
    }

    /// The rest of admission: places, values, the body type, the rate limit and the call.
    fn values(
        &self,
        grant: Grant,
        path: Vec<Box<str>>,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        let index = grant.route;
        let route = &self.routes[index];
        let Grant {
            caller,
            identity,
            access,
            proven,
            ..
        } = grant;
        let permits = places(route, caller, identity.as_deref())?;
        let (values, refusal) = values_or_refusal(route, head, path, trace, admission)?;
        body_type(route, head)?;
        let client = self.client(head);
        let (adaptive_permit, rate_check) = pacing(route, caller, identity.as_deref(), client)?;
        // After the rate, so that a flood of proofs cannot fill the replay store.
        let proven = self.asked_proof(route, head, proven)?;
        let holds = Holds {
            proven,
            caller,
            identity,
            access,
            permits,
            adaptive_permit,
            rate_check,
            client,
        };
        let mut call = assemble(index, route, head, trace, holds, values);
        call.refusal = refusal;
        Ok(call)
    }

    /// The first half of a gRPC call's admission, before its message is read. The
    /// values are empty until `late` reads them.
    pub(crate) fn early(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        let (index, _) = self.find_route(head, trace)?;
        let grant = self.grant(index, head, trace, admission, false)?;
        let route = &self.routes[index];
        // A bad key is refused before the message is read.
        if route.keyed
            && let Err(problem) = idempotency_key(head, route.max_key)
        {
            return Err(invalid(&[problem]));
        }
        let Grant {
            caller,
            identity,
            access,
            proven,
            ..
        } = grant;
        let permits = places(route, caller, identity.as_deref())?;
        let client = self.client(head);
        let (adaptive_permit, rate_check) = pacing(route, caller, identity.as_deref(), client)?;
        let proven = self.asked_proof(route, head, proven)?;
        let holds = Holds {
            proven,
            caller,
            identity,
            access,
            permits,
            adaptive_permit,
            rate_check,
            client,
        };
        Ok(assemble(
            index,
            route,
            head,
            trace,
            holds,
            Values::default(),
        ))
    }

    /// The second half of a gRPC call's admission, once its message is read. A
    /// head that names another route than `early` checked is admitted whole.
    pub(crate) fn late(
        &self,
        mut call: Call,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        let (index, path) = self.find_route(head, trace)?;
        if index != call.route {
            drop(call);
            return self.admit_head(head, trace, admission);
        }
        let route = &self.routes[index];
        let (values, refusal) = values_or_refusal(route, head, path, trace, admission)?;
        body_type(route, head)?;
        call.refusal = refusal;
        call.path = values.path;
        call.args = values.args;
        call.key = values.key;
        call.jar = values.jar;
        call.request = raw_request(route, head, values.raw_params);
        Ok(call)
    }
}

/// What admission holds before the values of a request are read.
pub(crate) struct Holds {
    pub(crate) proven: Option<Box<str>>,
    pub(crate) caller: Option<Caller>,
    pub(crate) identity: Option<Arc<Identity>>,
    pub(crate) access: Option<Access>,
    pub(crate) permits: [Option<Permit>; 3],
    pub(crate) adaptive_permit: Option<AdaptivePermit>,
    pub(crate) rate_check: Option<RateCheck>,
    pub(crate) client: Option<IpAddr>,
}

/// The values of a request, read from its head.
#[derive(Default)]
pub(crate) struct Values {
    pub(crate) path: Vec<Value>,
    pub(crate) args: Vec<Data>,
    pub(crate) key: Option<Keyed>,
    pub(crate) raw_params: Vec<Box<str>>,
    pub(crate) jar: Option<Arc<Jar>>,
}

/// The places of the tenant, of the group of routes and of the route. A refusal
/// drops what was taken before it, which gives it back.
pub(crate) fn places(
    route: &Route,
    caller: Option<Caller>,
    identity: Option<&Identity>,
) -> Result<[Option<Permit>; 3], Response> {
    let mut permits = [None, None, None];
    if let Some(tenants) = &route.tenants {
        let permit = match (caller, identity) {
            (Some(caller), _) => tenants.enter(caller.tenant),
            (_, Some(identity)) => tenants.enter_named(&identity.tenant),
            _ => Ok(None),
        };
        permits[0] = permit.map_err(|wait| too_many(wait.0))?;
    }
    for (at, gate) in [&route.outer_gate, &route.gate].into_iter().enumerate() {
        if let Some(gate) = gate {
            let permit = gate.enter().ok_or_else(|| Response::from(Error::Busy))?;
            permits[at + 1] = Some(permit);
        }
    }
    Ok(permits)
}

/// [`values_of`]. A route that words refused requests itself gets the refusal
/// to hand on, with no values, instead of an answer at once.
pub(crate) fn values_or_refusal(
    route: &Route,
    head: &Head<'_>,
    path: Vec<Box<str>>,
    trace: Option<&Arc<Trace>>,
    admission: Option<u16>,
) -> Result<(Values, Option<Box<Response>>), Response> {
    match values_of(route, head, path, trace, admission) {
        Ok(values) => Ok((values, None)),
        Err(refusal) if route.refused.is_some() && refusal.status == StatusCode::UNPROCESSABLE_ENTITY => {
            Ok((Values::default(), Some(Box::new(refusal))))
        }
        Err(refusal) => Err(refusal),
    }
}

/// The path, query and idempotency values, or the problems with them.
pub(crate) fn values_of(
    route: &Route,
    head: &Head<'_>,
    path: Vec<Box<str>>,
    trace: Option<&Arc<Trace>>,
    admission: Option<u16>,
) -> Result<Values, Response> {
    let _validation = trace.map(|trace| trace.span(SpanKind::Validation, admission));
    let mut problems = Vec::new();
    let raw_params = if route.request {
        path.clone()
    } else {
        Vec::new()
    };
    let path: Vec<Value> = path
        .into_iter()
        .enumerate()
        .map(|(i, part)| match route.path_params.get(i) {
            Some(param) => param.parse(Place::Path, &part).unwrap_or_else(|problem| {
                problems.push(problem);
                Value::Null
            }),
            None => Value::Text(part),
        })
        .collect();
    let args = if route.raw_query {
        Vec::new()
    } else {
        route.query.parse(head.query, head.headers).unwrap_or_else(|found| {
            problems.extend(found);
            Vec::new()
        })
    };
    let key = if route.keyed {
        let mut key = idempotency_key(head, route.max_key).unwrap_or_else(|problem| {
            problems.push(problem);
            None
        });
        // A header that the handler reads is part of the request: the same key
        // with another value is another request.
        if let Some(key) = &mut key
            && route.query.has_head()
        {
            key.request = with_head(&key.request, &route.query, head.headers);
        }
        key
    } else {
        None
    };
    if !problems.is_empty() {
        problems.truncate(MAX_PROBLEMS);
        return Err(invalid(&problems));
    }
    Ok(Values {
        path,
        args,
        key,
        raw_params,
        jar: route.jar.as_ref().map(|names| names.jar(head.headers)),
    })
}

/// The request line with the headers and cookies that the route declares.
fn with_head(request: &str, schema: &QuerySchema, headers: &HeaderMap) -> Box<str> {
    let mut said = String::from(request);
    for param in schema.head() {
        match param.origin() {
            Origin::Header(name) => {
                for value in headers.get_all(name) {
                    let _ = write!(said, "\n{name}: {}", value.as_bytes().escape_ascii());
                }
            }
            _ => {
                let value = cookie_value(headers, param.name());
                let _ = write!(said, "\ncookie {}: {value:?}", param.name());
            }
        }
    }
    said.into()
}

/// A JSON body must have a JSON content type. QUERY says so in its answer (RFC 10008).
pub(crate) fn body_type(route: &Route, head: &Head<'_>) -> Result<(), Response> {
    if route.body_type.is_none() || is_json(head.headers) {
        return Ok(());
    }
    // RFC 10008: a QUERY without a content type is a bad request.
    if route.json_query() && !head.headers.contains_key(CONTENT_TYPE) {
        // Nothing says how to read the body, so this is a 400 (RFC 10008).
        let fault = Fault::new("head", "is required. Send application/json");
        let problem = Problem::new(Place::Header, CONTENT_TYPE.as_str(), fault);
        return Err(accept_query(invalid(&[problem])));
    }
    let refusal = Response::from(Error::NotJson);
    Err(if route.json_query() {
        accept_query(refusal)
    } else {
        refusal
    })
}

/// The adaptive place and the rate of the caller, both taken for an invoked call.
pub(crate) fn pacing(
    route: &Route,
    caller: Option<Caller>,
    identity: Option<&Identity>,
    client: Option<IpAddr>,
) -> Result<(Option<AdaptivePermit>, Option<RateCheck>), Response> {
    let mut adaptive_permit = None;
    let mut rate_check = None;
    if let Some(gate) = &route.adaptive {
        adaptive_permit = Some(gate.enter().ok_or_else(|| Response::from(Error::Busy))?);
    }
    if let Some(rate) = &route.caller_rate {
        let subject = match (&route.auth, caller) {
            (Some(Bearer::Fixed(auth)), Some(caller)) => auth.rate_subject(caller),
            _ => None,
        };
        rate_check = rate.take(caller, subject, identity, client).map_err(rate_refused)?;
    }
    Ok((adaptive_permit, rate_check))
}

/// The answer to a request that its rate did not take.
pub(crate) fn rate_refused(reason: RateRefusal) -> Response {
    match reason {
        RateRefusal::Wait(wait) => too_many(wait),
        RateRefusal::Busy => Error::Busy.into(),
    }
}

fn raw_request(route: &Route, head: &Head<'_>, params: Vec<Box<str>>) -> Option<Box<RawRequest>> {
    route.request.then(|| {
        Box::new(RawRequest {
            method: head.method.clone(),
            path: head.path.into(),
            query: head.query.into(),
            headers: head.headers.clone(),
            body: Bytes::new(),
            flow: route.body_flow,
            pieces: None,
            params,
        })
    })
}

/// The `Last-Event-ID` header, when it is a short plain text.
fn last_event_id(headers: &http::HeaderMap) -> Option<Box<str>> {
    let value = headers.get("last-event-id")?.to_str().ok()?;
    (!value.is_empty() && value.len() <= 128).then(|| value.into())
}

pub(crate) fn assemble(
    index: usize,
    route: &Route,
    head: &Head<'_>,
    trace: Option<&Arc<Trace>>,
    holds: Holds,
    values: Values,
) -> Call {
    Call {
        route: index,
        body: route.body,
        caller: holds.caller,
        identity: holds.identity,
        access: holds.access,
        args: values.args,
        client: holds.client.filter(|_| route.client).map(Box::new),
        address: holds.client,
        if_none_match: (route.etag && matches!(*head.method, Method::GET | Method::HEAD))
            .then(|| etag::wanted(head.headers)),
        path: values.path,
        data: None,
        events: route.streams && wants_events(head.headers),
        last_event_id: (route.streams && wants_events(head.headers))
            .then(|| last_event_id(head.headers))
            .flatten(),
        live_body: route.live_body,
        essential: route.essential,
        permits: holds.permits,
        adaptive_permit: holds.adaptive_permit,
        body_arrived: None,
        rate_check: holds.rate_check.map(Waiting),
        key: values.key,
        trace: trace.cloned(),
        endpoint: None,
        request: raw_request(route, head, values.raw_params),
        depth: 0,
        until: None,
        max_body: route.max_body,
        refusal: None,
        jar: values.jar,
        session: None,
        proven: holds.proven,
        way: None,
        told: None,
    }
}
