//! The checks before a request runs, in this order: path (404), method (405),
//! credentials (401), permission (403), places (429, 503), values (400), body
//! type (415), rate (429).

use std::net::IpAddr;
use std::sync::Arc;

use bytes::Bytes;
use http::Method;
use http::header::{ALLOW, AUTHORIZATION, CONTENT_TYPE};
use v2_core::error::{invalid, too_many};
use v2_core::limits::Permit;
use v2_core::pulse::{SpanKind, Trace};
use v2_core::{Error, Response, etag};
use v2_schema::{MAX_PROBLEMS, Place, Problem, Value};
use v2_security::{Access, AdaptivePermit, Caller, Identity, RateRefusal, bearer_token};

use crate::app::App;
use crate::idempotency::{Keyed, idempotency_key};
use crate::inner::allowed;
use crate::media::{accept_query, is_json, wants_events};
use crate::request::{Call, Head, RawRequest};
use crate::route::{Bearer, Route};

/// What `Service::authorize` checked for one head: the route, and the caller
/// with its permissions. Takes no places, so it may wait for the body.
struct Grant {
    route: usize,
    caller: Option<Caller>,
    identity: Option<Identity>,
    access: Option<Access>,
}

impl App {
    pub(crate) fn admit_head(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
        invoke: bool,
    ) -> Result<Call, Response> {
        // Before routing: a preflight has no token and runs nothing.
        if let Some(answer) = self.preflight(head.method, head.headers) {
            return Err(answer);
        }
        let (index, path) = self.find_route(head, trace)?;
        let grant = self.grant(index, head, trace, admission)?;
        self.values(grant, path, head, trace, admission, invoke)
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

    /// Checks the credentials and the permission of a route. Takes no places,
    /// so a transport may call it before it reads the body.
    fn grant(
        &self,
        index: usize,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Grant, Response> {
        let route = &self.routes[index];
        let security = trace.map(|trace| trace.span(SpanKind::Security, admission));
        let (caller, identity, access) = match &route.auth {
            None => (None, None, None),
            Some(Bearer::Fixed(auth)) if route.optional => {
                // A public route: a right token gives the caller, anything else gives none.
                let caller = bearer_token(head.headers).and_then(|token| auth.verify(token));
                (caller, None, None)
            }
            Some(auth) => {
                let unauthorized = || Response::from(Error::UnknownCaller);
                // The header wins, also when it is wrong.
                let token = match &route.cookie {
                    Some(cookie) if !head.headers.contains_key(AUTHORIZATION) => {
                        cookie.token(head.method, head.headers)?
                    }
                    _ => bearer_token(head.headers).ok_or_else(unauthorized)?,
                };
                match auth {
                    Bearer::Fixed(auth) => {
                        let caller = auth.verify(token).ok_or_else(unauthorized)?;
                        let access = allowed(route, &**auth, caller)?;
                        (Some(caller), None, access)
                    }
                    Bearer::Identity(auth) => {
                        let identity = auth.verify(token).ok_or_else(|| {
                            if auth.unknown(token) {
                                Error::RolesUnknown.into()
                            } else {
                                unauthorized()
                            }
                        })?;
                        let access = match &route.access {
                            None => None,
                            Some(table) => Some(table.of(
                                &identity.tenant,
                                &identity.user_id,
                                &identity.permissions,
                            )?),
                        };
                        let access = match &identity.cap {
                            None => access,
                            Some(cap) => Some(
                                access
                                    .unwrap_or_else(|| Access::of_names(&identity.permissions))
                                    .capped(cap),
                            ),
                        };
                        if route
                            .permission
                            .as_deref()
                            .is_some_and(|name| match &access {
                                Some(access) => !access.permits(name),
                                None => !identity
                                    .permissions
                                    .iter()
                                    .any(|permission| permission == name),
                            })
                        {
                            return Err(Error::Forbidden.into());
                        }
                        (None, Some(identity), access)
                    }
                }
            }
        };
        drop(security);
        if let (Some(trace), Some(pulse)) = (trace, &self.pulse) {
            match (caller, &identity) {
                (Some(caller), _) => trace.tenant(pulse, &caller.tenant),
                (_, Some(identity)) => trace.tenant(pulse, &identity.tenant),
                _ => {}
            }
        }
        // After the credentials, so a request without them still gets its 401.
        self.check_write(head.method, head.headers)?;
        Ok(Grant {
            route: index,
            caller,
            identity,
            access,
        })
    }

    /// The rest of admission: places, values, the body type, the rate limit and the call.
    fn values(
        &self,
        grant: Grant,
        path: Vec<Box<str>>,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
        invoke: bool,
    ) -> Result<Call, Response> {
        let index = grant.route;
        let route = &self.routes[index];
        let Grant {
            caller,
            identity,
            access,
            ..
        } = grant;
        let permits = places(route, caller, identity.as_ref())?;
        let values = values_of(route, head, path, trace, admission)?;
        body_type(route, head)?;
        let client = self.client(head);
        let adaptive_permit = if invoke {
            pacing(route, caller, identity.as_ref(), client)?
        } else {
            None
        };
        let holds = Holds {
            caller,
            identity,
            access,
            permits,
            adaptive_permit,
            client,
        };
        Ok(assemble(index, route, head, trace, holds, values))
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
        let grant = self.grant(index, head, trace, admission)?;
        let route = &self.routes[index];
        let Grant {
            caller,
            identity,
            access,
            ..
        } = grant;
        let permits = places(route, caller, identity.as_ref())?;
        let client = self.client(head);
        let adaptive_permit = pacing(route, caller, identity.as_ref(), client)?;
        let holds = Holds {
            caller,
            identity,
            access,
            permits,
            adaptive_permit,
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
            return self.admit_head(head, trace, admission, true);
        }
        let route = &self.routes[index];
        let values = values_of(route, head, path, trace, admission)?;
        body_type(route, head)?;
        call.path = values.path;
        call.args = values.args;
        call.key = values.key;
        call.request = raw_request(route, head, values.raw_params);
        Ok(call)
    }
}

/// What admission holds before the values of a request are read.
pub(crate) struct Holds {
    pub(crate) caller: Option<Caller>,
    pub(crate) identity: Option<Identity>,
    pub(crate) access: Option<Access>,
    pub(crate) permits: [Option<Permit>; 3],
    pub(crate) adaptive_permit: Option<AdaptivePermit>,
    pub(crate) client: Option<IpAddr>,
}

/// The values of a request, read from its head.
#[derive(Default)]
pub(crate) struct Values {
    pub(crate) path: Vec<Value>,
    pub(crate) args: Vec<Value>,
    pub(crate) key: Option<Keyed>,
    pub(crate) raw_params: Vec<Box<str>>,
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
        route.query.parse(head.query).unwrap_or_else(|found| {
            problems.extend(found);
            Vec::new()
        })
    };
    let key = if route.keyed {
        idempotency_key(head).unwrap_or_else(|problem| {
            problems.push(problem);
            None
        })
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
    })
}

/// A JSON body must have a JSON content type. QUERY says so in its answer (RFC 10008).
pub(crate) fn body_type(route: &Route, head: &Head<'_>) -> Result<(), Response> {
    if route.body_type.is_none() || is_json(head.headers) {
        return Ok(());
    }
    // RFC 10008: a QUERY without a content type is a bad request.
    if route.json_query() && !head.headers.contains_key(CONTENT_TYPE) {
        let problem = Problem {
            place: Place::Header,
            field: CONTENT_TYPE.as_str().into(),
            message: "is required. Send application/json".into(),
        };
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
) -> Result<Option<AdaptivePermit>, Response> {
    let mut adaptive_permit = None;
    if let Some(gate) = &route.adaptive {
        adaptive_permit = Some(gate.enter().ok_or_else(|| Response::from(Error::Busy))?);
    }
    if let Some(rate) = &route.caller_rate {
        let subject = match (&route.auth, caller) {
            (Some(Bearer::Fixed(auth)), Some(caller)) => auth.rate_subject(caller),
            _ => None,
        };
        rate.take(caller, subject, identity, client)
            .map_err(|reason| match reason {
                RateRefusal::Wait(wait) => too_many(wait),
                RateRefusal::Busy => Error::Busy.into(),
            })?;
    }
    Ok(adaptive_permit)
}

fn raw_request(route: &Route, head: &Head<'_>, params: Vec<Box<str>>) -> Option<Box<RawRequest>> {
    route.request.then(|| {
        Box::new(RawRequest {
            method: head.method.clone(),
            path: head.path.into(),
            query: head.query.into(),
            headers: head.headers.clone(),
            body: Bytes::new(),
            params,
        })
    })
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
        essential: route.essential,
        permits: holds.permits,
        adaptive_permit: holds.adaptive_permit,
        key: values.key,
        trace: trace.cloned(),
        endpoint: None,
        request: raw_request(route, head, values.raw_params),
        depth: 0,
        until: None,
        max_body: route.max_body,
    }
}
