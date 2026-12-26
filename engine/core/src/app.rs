//! The application: routes plus the order in which a request is checked.

use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::{ACCEPT, ALLOW, AUTHORIZATION, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};

use crate::Value;
use crate::access::{Access, AccessTable};
use crate::auth::{
    Authenticator, Caller, CookieLogin, Identity, IdentityAuthenticator, bearer_token,
    valid_permission,
};
use crate::client::Proxies;
use crate::edge::Extra;
use crate::error::{Error, invalid, too_many};
use crate::etag;
use crate::limits::{Gate, Permit, Tenants};
use crate::native::ListQuery;
use crate::pulse::{Pulse, SpanKind, Trace};
use crate::query::{Param, QuerySchema};
use crate::route_limits::{
    Adaptive, AdaptiveLimit, AdaptivePermit, CallerRate, RateRefusal, RateStore, RouteRate,
};
use crate::router::Router;
use crate::schema::{Data, MAX_PROBLEMS, Place, Problem, Type, parse_json};

/// Request line and headers, before any body is read.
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

/// What `Service::authorize` checked for one head: the route, and the caller
/// with its permissions. Takes no places, so it may wait for the body.
struct Grant {
    route: usize,
    caller: Option<Caller>,
    identity: Option<Identity>,
    access: Option<Access>,
}

/// A request that passed routing, auth and validation.
#[derive(Debug)]
pub struct Call {
    route: usize,
    pub body: BodyRule,
    pub caller: Option<Caller>,
    /// Owned claims when authentication uses a live identity provider.
    pub identity: Option<Identity>,
    /// What the caller may do, when the routes use roles.
    pub access: Option<Access>,
    /// Query arguments in schema order.
    pub args: Vec<Value>,
    /// Who sent the request, for a route that asks: the peer, or what a trusted
    /// proxy said. Boxed, so other requests stay small.
    pub client: Option<Box<IpAddr>>,
    /// The resolved client address for every route, also one that does not
    /// ask for `client`. Anonymous session seats count per address.
    pub address: Option<IpAddr>,
    /// `If-None-Match`, kept for a route with an `ETag`.
    if_none_match: Option<Box<str>>,
    /// Values of the `{name}` path parts in order.
    pub path: Vec<Value>,
    /// The JSON body of a route with a body type.
    pub data: Option<Data>,
    /// The client asked for server-sent events.
    pub events: bool,
    /// Still served when the server has almost no room left.
    pub essential: bool,
    /// Places of the tenant and of the unit. The transport takes them out and
    /// keeps them until the response has been sent.
    pub permits: [Option<Permit>; 2],
    /// Place in an adaptive route's gate, held until the response has been sent.
    pub adaptive_permit: Option<AdaptivePermit>,
    /// The `Idempotency-Key` of a route that takes one, when it was sent.
    pub key: Option<Keyed>,
    /// Trace context supplied by the transport when Pulse is enabled.
    pub trace: Option<Arc<Trace>>,
    /// Parent for spans in the operation.
    pub endpoint: Option<u16>,
    /// The request parts, only for a route that set `request`.
    pub request: Option<Box<RawRequest>>,
}

/// A request that the client may send again with the same key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyed {
    /// 1 to 255 visible ASCII characters.
    pub key: Box<str>,
    /// Method, path and query string. Together with the body this is what
    /// must be the same when the key comes again.
    pub request: Box<str>,
}

/// The request as a route with `request` set receives it. `App::run` fills in
/// the body, which it has.
#[derive(Debug)]
pub struct RawRequest {
    pub method: Method,
    pub path: Box<str>,
    pub query: Box<str>,
    pub headers: HeaderMap,
    pub body: Bytes,
    /// The decoded `{name}` and `{name:*}` values, in order. Empty when the route has none.
    pub params: Vec<Box<str>>,
}

/// The header of an idempotency key.
pub const IDEMPOTENCY_KEY: &str = "idempotency-key";
/// The most bytes of a key.
pub const MAX_KEY: usize = 255;

/// The source of a stream failed after the response had started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

type Source = Box<dyn FnMut(&mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> + Send>;

/// A response body that arrives in parts. Dropping it is how a transport stops
/// the source.
pub struct Parts {
    source: Source,
    /// Sent when nothing happened for a while. It keeps the connection alive
    /// and means nothing to the client.
    pub quiet: Bytes,
}

impl Parts {
    /// `source` is polled like a future. It returns `None` at the end and is not
    /// polled again after that or after an error.
    pub fn new<F>(quiet: Bytes, source: F) -> Self
    where
        F: FnMut(&mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> + Send + 'static,
    {
        Self {
            source: Box::new(source),
            quiet,
        }
    }

    /// Losing this future loses no part.
    pub async fn next(&mut self) -> Option<Result<Bytes, Broken>> {
        std::future::poll_fn(|cx| (self.source)(cx)).await
    }
}

impl fmt::Debug for Parts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parts").finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: StatusCode,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Bytes,
    /// Follows `body`.
    pub parts: Option<Parts>,
}

impl Response {
    pub fn empty(status: StatusCode) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Bytes::new(),
            parts: None,
        }
    }

    pub fn json(body: Vec<u8>) -> Self {
        Self::empty(StatusCode::OK)
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body)
    }

    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.push((name, value));
        self
    }

    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    pub fn parts(mut self, parts: Parts) -> Self {
        self.parts = Some(parts);
        self
    }
}

/// An answer that is ready now, or work that has to wait.
///
/// Dropping the future is how a transport cancels the work.
pub enum Reply {
    Now(Response),
    Later(Pin<Box<dyn Future<Output = Response> + Send>>),
}

/// What a transport needs from an application.
pub trait Service: Send + Sync + 'static {
    /// Select the configured HTTP representation of a framework error.
    fn format_error(&self, response: Response) -> Response {
        response
    }

    /// Checks the head. The refusal in `Err` is sent without reading the body.
    fn admit(&self, head: &Head<'_>) -> Result<Call, Response>;
    /// Checks a session upgrade before individual messages invoke the route.
    fn check_session(&self, head: &Head<'_>) -> Result<Call, Response> {
        self.admit(head)
    }
    /// Checks a head with a live trace. Services can add their own admission spans.
    fn admit_traced(
        &self,
        head: &Head<'_>,
        trace: &Arc<Trace>,
        _admission: Option<u16>,
    ) -> Result<Call, Response> {
        self.admit(head).map(|mut call| {
            call.trace = Some(trace.clone());
            call
        })
    }
    /// Headers for every answer that does not set them itself.
    fn default_headers(&self) -> &Extra {
        &[]
    }
    /// Get the optional process-local request sink used by the transport.
    fn pulse(&self) -> Option<&Arc<Pulse>> {
        None
    }
    /// Checks a head before its body is read: the route, the credentials, the
    /// places and the rate limits. The values of the request come in `admit_late`.
    fn admit_early(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response>;
    /// Reads the values of a head that `admit_early` checked, once its body is read.
    fn admit_late(
        &self,
        call: Call,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response>;
    /// Whether a connection from this socket peer is a trusted proxy.
    fn trusts_proxy(&self, _peer: IpAddr) -> bool {
        false
    }
    /// Runs an admitted call. Must not block the thread.
    fn run(&self, call: Call, body: Bytes) -> Reply;
}

type Operation = Box<dyn Fn(Call, Bytes) -> Reply + Send + Sync>;

enum Bearer {
    Fixed(Arc<dyn Authenticator>),
    Identity(Arc<dyn IdentityAuthenticator>),
}

pub struct Route {
    method: Method,
    path: Arc<str>,
    auth: Option<Bearer>,
    cookie: Option<Arc<CookieLogin>>,
    permission: Option<Box<str>>,
    access: Option<Arc<AccessTable>>,
    path_params: Vec<Param>,
    query: QuerySchema,
    body: BodyRule,
    body_type: Option<Type>,
    tenants: Option<Arc<Tenants>>,
    gate: Option<Arc<Gate>>,
    caller_rate: Option<CallerRate>,
    adaptive: Option<Arc<Adaptive>>,
    essential: bool,
    keyed: bool,
    streams: bool,
    request: bool,
    raw_query: bool,
    etag: bool,
    client: bool,
    operation: Operation,
}

impl Route {
    /// A route that answers with a Rust closure.
    pub fn new<F>(method: Method, path: &str, operation: F) -> Self
    where
        F: Fn(Call, Bytes) -> Reply + Send + Sync + 'static,
    {
        // A QUERY carries its query in the body (RFC 10008). A GET has none.
        let body = if method == Method::GET {
            BodyRule::Forbidden
        } else {
            BodyRule::Allowed
        };
        Self {
            method,
            path: path.into(),
            auth: None,
            cookie: None,
            permission: None,
            access: None,
            path_params: Vec::new(),
            query: QuerySchema::default(),
            body,
            body_type: None,
            tenants: None,
            gate: None,
            caller_rate: None,
            adaptive: None,
            essential: false,
            keyed: false,
            streams: false,
            request: false,
            raw_query: false,
            etag: false,
            client: false,
            operation: Box::new(operation),
        }
    }

    /// A `GET` route in the native lane.
    pub fn list(path: &str, list: ListQuery) -> Self {
        Self::new(Method::GET, path, move |call, _| {
            let _span = call
                .trace
                .as_ref()
                .map(|trace| trace.span(SpanKind::Native, call.endpoint));
            Reply::Now(list.run(&call))
        })
    }

    /// A public route that always answers 200 with the same body, such as
    /// `/openapi.json`. Its query string is not checked, and a body is refused.
    pub fn fixed(
        method: Method,
        path: &str,
        headers: Vec<(HeaderName, HeaderValue)>,
        body: Bytes,
    ) -> Self {
        let mut route = Self::new(method, path, move |_, _| {
            let mut response = Response::empty(StatusCode::OK).body(body.clone());
            response.headers.clone_from(&headers);
            Reply::Now(response)
        })
        .raw_query(true);
        route.body = BodyRule::Forbidden;
        route
    }

    /// Requires a bearer token that `auth` accepts.
    pub fn bearer(mut self, auth: Arc<dyn Authenticator>) -> Self {
        self.auth = Some(Bearer::Fixed(auth));
        self
    }

    /// Requires a bearer token that yields an owned identity.
    pub fn identity_bearer(mut self, auth: Arc<dyn IdentityAuthenticator>) -> Self {
        self.auth = Some(Bearer::Identity(auth));
        self
    }

    /// Also takes the token from a cookie when there is no `Authorization` header.
    pub fn cookie(mut self, login: Arc<CookieLogin>) -> Self {
        self.cookie = Some(login);
        self
    }

    /// Requires the verified caller to hold this permission before dispatch.
    pub fn allow(mut self, permission: &str) -> Self {
        self.permission = Some(permission.into());
        self
    }

    /// Finds what the roles of the caller allow. Without it only the names in the token count.
    pub fn roles(mut self, table: Arc<AccessTable>) -> Self {
        self.access = Some(table);
        self
    }

    /// Limits for each tenant, shared by all routes that name the same one.
    pub fn tenants(mut self, tenants: Arc<Tenants>) -> Self {
        self.tenants = Some(tenants);
        self
    }

    /// Requests at the same time, together with all routes of the same gate.
    pub fn gate(mut self, gate: Arc<Gate>) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Adds a quota for each caller or anonymous peer on this route.
    pub fn caller_rate(mut self, rate: RouteRate, store: Arc<dyn RateStore>) -> Self {
        self.caller_rate = Some(CallerRate::new(
            self.method.as_str(),
            &self.path,
            rate,
            store,
        ));
        self
    }

    /// Adds a worker-local concurrency cap that responds to the route's latency.
    pub fn adaptive_limit(mut self, limit: AdaptiveLimit) -> Self {
        self.adaptive = Some(Adaptive::new(limit));
        self
    }

    /// Keeps working when the server is almost full, such as a health check.
    pub fn essential(mut self, essential: bool) -> Self {
        self.essential = essential;
        self
    }

    /// Reads the `Idempotency-Key` header into `Call::key`.
    pub fn keyed(mut self, keyed: bool) -> Self {
        self.keyed = keyed;
        self
    }

    /// Negotiates the event-stream representation for a streaming route.
    pub fn streams(mut self, streams: bool) -> Self {
        self.streams = streams;
        self
    }

    /// Passes the request parts (method, path, query, headers, body) to the
    /// operation. It copies the headers on each call, so only routes that need
    /// them set it.
    pub fn request(mut self, request: bool) -> Self {
        self.request = request;
        self
    }

    /// The query string is not checked against the schema. The handler reads
    /// it from `RawRequest::query`. Used by raw routes only.
    pub fn raw_query(mut self, raw_query: bool) -> Self {
        self.raw_query = raw_query;
        self
    }

    /// Answers carry an `ETag`, and a request that has it gets 304.
    pub fn etag(mut self, etag: bool) -> Self {
        self.etag = etag;
        self
    }

    /// The operation reads who the client is.
    pub fn client(mut self, client: bool) -> Self {
        self.client = client;
        self
    }

    /// Types of the `{name}` path parts in order. Without one, a part is text.
    pub fn path_params(mut self, params: Vec<Param>) -> Self {
        self.path_params = params;
        self
    }

    pub fn query(mut self, schema: QuerySchema) -> Self {
        self.query = schema;
        self
    }

    /// The body is JSON of this type, or there is no body at all.
    pub fn json_body(mut self, ty: Option<Type>) -> Self {
        self.body = match ty {
            Some(_) => BodyRule::Allowed,
            None => BodyRule::Forbidden,
        };
        self.body_type = ty;
        self
    }

    /// A QUERY whose body is JSON. Its answers say so in `Accept-Query`.
    fn json_query(&self) -> bool {
        self.method == Method::QUERY && self.body_type.is_some()
    }
}

/// The header that names the media types a QUERY route reads (RFC 10008).
pub const ACCEPT_QUERY: &str = "accept-query";

fn accept_query(response: Response) -> Response {
    // A Structured Fields list with one string.
    response.header(
        HeaderName::from_static(ACCEPT_QUERY),
        HeaderValue::from_static("\"application/json\""),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// Paths start with `/`. A parameter fills a whole segment: `/orders/{id}`.
    BadPath(Box<str>),
    Duplicate(Method, Box<str>),
    BadPermission(Method, Box<str>),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadPath(path) => write!(f, "route path {path:?} is not valid"),
            Self::Duplicate(method, path) => {
                write!(f, "route {method} {path} is declared more than once")
            }
            Self::BadPermission(method, path) => {
                write!(
                    f,
                    "route {method} {path} needs bearer authentication and a valid permission name"
                )
            }
        }
    }
}

impl std::error::Error for BuildError {}

/// An immutable set of routes, built once at startup.
pub struct App {
    router: Router,
    routes: Vec<Route>,
    pulse: Option<Arc<Pulse>>,
    problem_details: bool,
    headers: Vec<(HeaderName, HeaderValue)>,
    proxies: Option<Proxies>,
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "App({} routes)", self.routes.len())
    }
}

impl App {
    pub fn new(routes: Vec<Route>) -> Result<Self, BuildError> {
        let mut router = Router::default();
        for (index, route) in routes.iter().enumerate() {
            if !valid_path(&route.path) {
                return Err(BuildError::BadPath(route.path.as_ref().into()));
            }
            if route
                .permission
                .as_deref()
                .is_some_and(|permission| route.auth.is_none() || !valid_permission(permission))
            {
                return Err(BuildError::BadPermission(
                    route.method.clone(),
                    route.path.as_ref().into(),
                ));
            }
            if !router.add(route.method.clone(), &route.path, index) {
                return Err(BuildError::Duplicate(
                    route.method.clone(),
                    route.path.as_ref().into(),
                ));
            }
        }
        Ok(Self {
            router,
            routes,
            pulse: None,
            problem_details: false,
            headers: Vec::new(),
            proxies: None,
        })
    }

    /// Enable Pulse for transports serving this application.
    pub fn with_pulse(mut self, pulse: Arc<Pulse>) -> Self {
        self.pulse = Some(pulse);
        self
    }

    /// Headers for every answer, such as the security headers.
    pub fn with_headers(mut self, headers: Vec<(HeaderName, HeaderValue)>) -> Self {
        self.headers = headers;
        self
    }

    /// Believe the forwarding header of these proxies.
    pub fn with_proxies(mut self, proxies: Proxies) -> Self {
        self.proxies = Some(proxies);
        self
    }

    fn client(&self, head: &Head<'_>) -> Option<IpAddr> {
        head.peer.map(|peer| match &self.proxies {
            Some(proxies) => proxies.client(peer, head.headers),
            None => peer.to_canonical(),
        })
    }

    /// Use RFC 9457 for framework errors sent by the HTTP transports.
    pub fn with_problem_details(mut self, enabled: bool) -> Self {
        self.problem_details = enabled;
        self
    }
}

fn valid_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let last = rest.split('/').count() - 1;
    rest.split('/').enumerate().all(|(at, segment)| {
        match segment
            .strip_prefix('{')
            .and_then(|inner| inner.strip_suffix('}'))
        {
            // `{name:*}` takes the rest of the path, so it must be the last segment.
            Some(name) => match name.strip_suffix(":*") {
                Some(name) => at == last && !name.is_empty() && !name.contains(['{', '}', ':']),
                None => !name.is_empty() && !name.contains(['{', '}']),
            },
            None => !segment.contains(['{', '}', '?', '#', '%']),
        }
    })
}

impl Service for App {
    fn format_error(&self, response: Response) -> Response {
        if self.problem_details {
            crate::error::problem_details(response)
        } else {
            response
        }
    }

    /// Order: path (404), method (405), credentials (401), permission (403), limits of the tenant
    /// (429) and the unit (503), path and query values (400), body type (415, or 400 for a
    /// QUERY that names none).
    fn admit(&self, head: &Head<'_>) -> Result<Call, Response> {
        self.admit_head(head, None, None, true)
    }

    fn check_session(&self, head: &Head<'_>) -> Result<Call, Response> {
        self.admit_head(head, None, None, false)
    }

    fn admit_traced(
        &self,
        head: &Head<'_>,
        trace: &Arc<Trace>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        self.admit_head(head, Some(trace), admission, true)
    }

    fn pulse(&self) -> Option<&Arc<Pulse>> {
        self.pulse.as_ref()
    }

    fn default_headers(&self) -> &Extra {
        &self.headers
    }

    fn admit_early(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        self.early(head, trace, admission)
    }

    fn admit_late(
        &self,
        call: Call,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        self.late(call, head, trace, admission)
    }

    fn trusts_proxy(&self, peer: IpAddr) -> bool {
        self.proxies
            .as_ref()
            .is_some_and(|proxies| proxies.trusts(peer.to_canonical()))
    }

    fn run(&self, mut call: Call, body: Bytes) -> Reply {
        let route = &self.routes[call.route];
        let permit = call.adaptive_permit.take();
        let sample = route.adaptive.as_ref().map(Adaptive::sample);
        let tag = call.if_none_match.take();
        let reply = run_route(route, call, body);
        let json_query = route.json_query();
        if !json_query && sample.is_none() && tag.is_none() {
            return reply;
        }
        let finish = move |response: Response| {
            if let Some(sample) = sample {
                sample.answered(response.status.is_success());
            }
            drop(permit);
            let response = match &tag {
                Some(wanted) => etag::apply(response, wanted),
                None => response,
            };
            if json_query {
                accept_query(response)
            } else {
                response
            }
        };
        match reply {
            Reply::Now(response) => Reply::Now(finish(response)),
            Reply::Later(work) => Reply::Later(Box::pin(async move { finish(work.await) })),
        }
    }
}

fn run_route(route: &Route, mut call: Call, body: Bytes) -> Reply {
    if let Some(ty) = &route.body_type {
        let _validation = call
            .trace
            .as_ref()
            .map(|trace| trace.span(SpanKind::Validation, call.endpoint));
        match parse_json(ty, &body) {
            Ok(data) => call.data = Some(data),
            Err(problems) => return Reply::Now(invalid(&problems)),
        }
    }
    if let Some(raw) = call.request.as_deref_mut() {
        raw.body = body.clone();
    }
    (route.operation)(call, body)
}

impl App {
    fn admit_head(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
        invoke: bool,
    ) -> Result<Call, Response> {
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
            trace.route(&self.routes[index].path);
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
                        let access = match &route.access {
                            None => None,
                            Some(table) => {
                                let (tenant, user, claimed) =
                                    auth.member(caller).ok_or(Error::Forbidden)?;
                                Some(table.of(tenant, user, claimed)?)
                            }
                        };
                        if route
                            .permission
                            .as_deref()
                            .is_some_and(|name| match &access {
                                Some(access) => !access.permits(name),
                                None => !auth.permits(caller, name),
                            })
                        {
                            return Err(Error::Forbidden.into());
                        }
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
    fn early(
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
    fn late(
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
struct Holds {
    caller: Option<Caller>,
    identity: Option<Identity>,
    access: Option<Access>,
    permits: [Option<Permit>; 2],
    adaptive_permit: Option<AdaptivePermit>,
    client: Option<IpAddr>,
}

/// The values of a request, read from its head.
#[derive(Default)]
struct Values {
    path: Vec<Value>,
    args: Vec<Value>,
    key: Option<Keyed>,
    raw_params: Vec<Box<str>>,
}

/// The places of the tenant and of the unit.
fn places(
    route: &Route,
    caller: Option<Caller>,
    identity: Option<&Identity>,
) -> Result<[Option<Permit>; 2], Response> {
    let mut permits = [None, None];
    if let Some(tenants) = &route.tenants {
        let permit = match (caller, identity) {
            (Some(caller), _) => tenants.enter(caller.tenant),
            (_, Some(identity)) => tenants.enter_named(&identity.tenant),
            _ => Ok(None),
        };
        permits[0] = permit.map_err(|wait| too_many(wait.0))?;
    }
    if let Some(gate) = &route.gate {
        let permit = gate.enter().ok_or_else(|| Response::from(Error::Busy))?;
        permits[1] = Some(permit);
    }
    Ok(permits)
}

/// The path, query and idempotency values, or the problems with them.
fn values_of(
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
fn body_type(route: &Route, head: &Head<'_>) -> Result<(), Response> {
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
fn pacing(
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

fn assemble(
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
    }
}

/// Headers the engine sets itself. A handler may not set them.
const ENGINE_HEADERS: [&str; 7] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
    "te",
    "trailer",
];

/// Checks a header that a handler sets on a response. The name must be a token,
/// the value must have no control characters or line breaks, and connection
/// fields are refused (RFC 9114, section 4.2).
pub fn response_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), &'static str> {
    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "is not a valid header name")?;
    if ENGINE_HEADERS.contains(&name.as_str()) {
        return Err("is set by the engine and cannot be set by a handler");
    }
    let value =
        HeaderValue::from_str(value).map_err(|_| "has a control character or a line break")?;
    Ok((name, value))
}

fn idempotency_key(head: &Head<'_>) -> Result<Option<Keyed>, Problem> {
    let mut values = head.headers.get_all(IDEMPOTENCY_KEY).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let bytes = value.as_bytes();
    if values.next().is_some()
        || bytes.is_empty()
        || bytes.len() > MAX_KEY
        || !bytes.iter().all(u8::is_ascii_graphic)
    {
        return Err(Problem {
            place: Place::Header,
            field: IDEMPOTENCY_KEY.into(),
            message: format!("must be one value of 1 to {MAX_KEY} visible ASCII characters"),
        });
    }
    let key = std::str::from_utf8(bytes).expect("ASCII").into();
    let request = format!("{} {}?{}", head.method, head.path, head.query).into();
    Ok(Some(Keyed { key, request }))
}

fn wants_events(headers: &HeaderMap) -> bool {
    headers.get_all(ACCEPT).iter().any(|value| {
        split_media(value.as_bytes(), b',').any(|one| {
            let mut parts = split_media(one, b';');
            let name = parts.next().unwrap_or(one).trim_ascii();
            name.eq_ignore_ascii_case(b"text/event-stream")
                && parts.all(|part| {
                    let mut fields = part.splitn(2, |b| *b == b'=');
                    let name = fields.next().unwrap_or(part).trim_ascii();
                    !name.eq_ignore_ascii_case(b"q")
                        || fields
                            .next()
                            .is_some_and(|q| positive_quality(q.trim_ascii()))
                })
        })
    })
}

fn split_media(value: &[u8], separator: u8) -> impl Iterator<Item = &[u8]> {
    let mut quoted = false;
    let mut escaped = false;
    value.split(move |byte| match *byte {
        _ if std::mem::take(&mut escaped) => false,
        b'"' => {
            quoted = !quoted;
            false
        }
        b'\\' if quoted => {
            escaped = true;
            false
        }
        byte => !quoted && byte == separator,
    })
}

fn positive_quality(q: &[u8]) -> bool {
    match q {
        b"1" => true,
        [whole @ (b'0' | b'1'), b'.', decimals @ ..] if decimals.len() <= 3 => {
            if *whole == b'1' {
                decimals.iter().all(|digit| *digit == b'0')
            } else {
                decimals.iter().all(u8::is_ascii_digit)
                    && decimals.iter().any(|digit| *digit != b'0')
            }
        }
        _ => false,
    }
}

/// Exactly one `content-type`, and it says JSON. Parameters such as
/// `charset=utf-8` are ignored, because JSON is always UTF-8.
fn is_json(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return false;
    };
    value
        .as_bytes()
        .split(|b| *b == b';')
        .next()
        .is_some_and(|name| name.trim_ascii().eq_ignore_ascii_case(b"application/json"))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn ok_route(method: Method, path: &str) -> Route {
        Route::new(method, path, |_, _| {
            Reply::Now(Response::empty(StatusCode::OK))
        })
    }

    fn head<'a>(method: &'a Method, path: &'a str, headers: &'a HeaderMap) -> Head<'a> {
        Head {
            method,
            path,
            query: "",
            headers,
            peer: None,
        }
    }

    #[test]
    fn head_is_answered_by_the_get_route_only_on_a_miss() {
        let app = App::new(vec![ok_route(Method::GET, "/items/{id}")]).unwrap();
        let headers = HeaderMap::new();
        assert!(
            app.admit(&head(&Method::HEAD, "/items/7", &headers))
                .is_ok()
        );
        assert!(app.admit(&head(&Method::GET, "/items/7", &headers)).is_ok());
        let refused = app
            .admit(&head(&Method::PUT, "/items/7", &headers))
            .unwrap_err();
        assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);
    }

    #[test]
    fn head_without_a_get_route_is_refused() {
        let app = App::new(vec![ok_route(Method::POST, "/items")]).unwrap();
        let headers = HeaderMap::new();
        let refused = app
            .admit(&head(&Method::HEAD, "/items", &headers))
            .unwrap_err();
        assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);
    }

    fn query_route(path: &str) -> Route {
        ok_route(Method::QUERY, path).json_body(Some(Type::Object(Vec::new())))
    }

    fn with_type(value: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(value));
        headers
    }

    fn accepts_query(response: &Response) -> bool {
        response
            .headers
            .iter()
            .any(|(name, value)| name == ACCEPT_QUERY && value == "\"application/json\"")
    }

    #[test]
    fn a_query_route_takes_a_body_and_a_get_route_does_not() {
        assert_eq!(ok_route(Method::GET, "/a").body, BodyRule::Forbidden);
        assert_eq!(ok_route(Method::QUERY, "/a").body, BodyRule::Allowed);
        let app = App::new(vec![query_route("/a")]).unwrap();
        let call = app
            .admit(&head(&Method::QUERY, "/a", &with_type("application/json")))
            .unwrap();
        assert_eq!(call.body, BodyRule::Allowed);
    }

    #[test]
    fn head_and_get_are_not_answered_by_a_query_route() {
        let app = App::new(vec![query_route("/a")]).unwrap();
        let headers = with_type("application/json");
        for method in [Method::HEAD, Method::GET] {
            let refused = app.admit(&head(&method, "/a", &headers)).unwrap_err();
            assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);
            let allow = refused.headers.iter().find(|(name, _)| name == ALLOW);
            assert_eq!(allow.unwrap().1, "QUERY");
        }
    }

    #[test]
    fn get_and_query_share_a_path() {
        let app = App::new(vec![ok_route(Method::GET, "/a"), query_route("/a")]).unwrap();
        let json = with_type("application/json");
        let get = app.admit(&head(&Method::GET, "/a", &json)).unwrap();
        let query = app.admit(&head(&Method::QUERY, "/a", &json)).unwrap();
        assert_eq!((get.route, query.route), (0, 1));
        // HEAD stays with GET.
        assert_eq!(
            app.admit(&head(&Method::HEAD, "/a", &json)).unwrap().route,
            0
        );
        let refused = app.admit(&head(&Method::POST, "/a", &json)).unwrap_err();
        let allow = refused.headers.iter().find(|(name, _)| name == ALLOW);
        assert_eq!(allow.unwrap().1, "GET, QUERY");
    }

    #[test]
    fn a_query_needs_a_json_content_type() {
        let app = App::new(vec![query_route("/a")]).unwrap();
        let missing = app
            .admit(&head(&Method::QUERY, "/a", &HeaderMap::new()))
            .unwrap_err();
        assert_eq!(missing.status, StatusCode::BAD_REQUEST);
        assert!(accepts_query(&missing));
        let other = app
            .admit(&head(&Method::QUERY, "/a", &with_type("text/plain")))
            .unwrap_err();
        assert_eq!(other.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(accepts_query(&other));
        // A POST without a content type keeps its 415, without Accept-Query.
        let post = ok_route(Method::POST, "/b").json_body(Some(Type::Object(Vec::new())));
        let app = App::new(vec![post]).unwrap();
        let refused = app
            .admit(&head(&Method::POST, "/b", &HeaderMap::new()))
            .unwrap_err();
        assert_eq!(refused.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(!accepts_query(&refused));
    }

    #[test]
    fn query_answers_carry_accept_query() {
        let app = App::new(vec![query_route("/a"), ok_route(Method::QUERY, "/raw")]).unwrap();
        let json = with_type("application/json");
        let call = app.admit(&head(&Method::QUERY, "/a", &json)).unwrap();
        let Reply::Now(answer) = app.run(call, Bytes::from_static(b"{}")) else {
            panic!("answered at once")
        };
        assert_eq!(answer.status, StatusCode::OK);
        assert!(accepts_query(&answer));
        let call = app.admit(&head(&Method::QUERY, "/a", &json)).unwrap();
        let Reply::Now(broken) = app.run(call, Bytes::from_static(b"{")) else {
            panic!("answered at once")
        };
        assert_eq!(broken.status, StatusCode::BAD_REQUEST);
        assert!(accepts_query(&broken));
        // A route without a JSON body type does not say what it reads.
        let call = app.admit(&head(&Method::QUERY, "/raw", &json)).unwrap();
        let Reply::Now(raw) = app.run(call, Bytes::new()) else {
            panic!("answered at once")
        };
        assert!(!accepts_query(&raw));
    }

    #[test]
    fn extension_methods_are_routed() {
        let propfind = Method::from_bytes(b"PROPFIND").unwrap();
        let app = App::new(vec![ok_route(propfind.clone(), "/dav")]).unwrap();
        let headers = HeaderMap::new();
        assert!(app.admit(&head(&propfind, "/dav", &headers)).is_ok());
        assert!(app.admit(&head(&Method::GET, "/dav", &headers)).is_err());
    }

    #[test]
    fn request_parts_are_kept_only_for_routes_that_ask() {
        let mut headers = HeaderMap::new();
        headers.insert("origin", HeaderValue::from_static("https://a.example"));
        let plain = App::new(vec![ok_route(Method::POST, "/a")]).unwrap();
        let call = plain.admit(&head(&Method::POST, "/a", &headers)).unwrap();
        assert!(call.request.is_none());
        let asking = App::new(vec![ok_route(Method::POST, "/a").request(true)]).unwrap();
        let call = asking.admit(&head(&Method::POST, "/a", &headers)).unwrap();
        let raw = call.request.as_deref().unwrap();
        assert_eq!(raw.path.as_ref(), "/a");
        assert_eq!(
            raw.headers.get("origin").unwrap().to_str().unwrap(),
            "https://a.example"
        );
    }

    #[test]
    fn run_fills_in_the_request_body() {
        let seen: Arc<Mutex<Option<Bytes>>> = Arc::default();
        let sink = seen.clone();
        let route = Route::new(Method::POST, "/a", move |call, _| {
            *sink.lock().unwrap() = call.request.map(|raw| raw.body);
            Reply::Now(Response::empty(StatusCode::OK))
        })
        .request(true);
        let app = App::new(vec![route]).unwrap();
        let headers = HeaderMap::new();
        let call = app.admit(&head(&Method::POST, "/a", &headers)).unwrap();
        let _ = app.run(call, Bytes::from_static(b"hello"));
        assert_eq!(seen.lock().unwrap().as_deref(), Some(&b"hello"[..]));
    }

    #[test]
    fn a_fixed_route_answers_the_same_body() {
        let headers = vec![(CONTENT_TYPE, HeaderValue::from_static("application/json"))];
        let route = Route::fixed(
            Method::GET,
            "/openapi.json",
            headers,
            Bytes::from_static(b"{}"),
        );
        assert_eq!(route.body, BodyRule::Forbidden);
        let app = App::new(vec![route]).unwrap();
        let none = HeaderMap::new();
        for _ in 0..2 {
            let mut asked = head(&Method::GET, "/openapi.json", &none);
            asked.query = "anything=1";
            let call = app.admit(&asked).unwrap();
            let Reply::Now(answer) = app.run(call, Bytes::new()) else {
                panic!("answered at once")
            };
            assert_eq!(answer.status, StatusCode::OK);
            assert_eq!(&answer.body[..], b"{}");
            assert_eq!(answer.headers[0].1, "application/json");
        }
        assert!(
            app.admit(&head(&Method::HEAD, "/openapi.json", &none))
                .is_ok()
        );
    }

    #[test]
    fn response_headers_are_checked() {
        assert!(response_header("Set-Cookie", "a=b; Path=/").is_ok());
        // A route may state the length of its body (a HEAD answer needs it).
        assert!(response_header("content-length", "3").is_ok());
        assert_eq!(
            response_header("Transfer-Encoding", "chunked").unwrap_err(),
            "is set by the engine and cannot be set by a handler"
        );
        assert!(response_header("connection", "close").is_err());
        assert!(response_header("Transfer-Encoding", "chunked").is_err());
        assert!(response_header("x-a", "one\r\ntwo").is_err());
        assert!(response_header("bad name", "x").is_err());
        assert!(response_header(":status", "200").is_err());
    }
}
