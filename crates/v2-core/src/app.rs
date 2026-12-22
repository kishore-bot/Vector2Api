//! The application: routes plus the order in which a request is checked.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http::header::{ACCEPT, ALLOW, CONTENT_TYPE};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};

use crate::Value;
use crate::auth::{
    Authenticator, Caller, Identity, IdentityAuthenticator, bearer_token, valid_permission,
};
use crate::error::{Error, invalid, too_many};
use crate::limits::{Gate, Permit, Tenants};
use crate::native::ListQuery;
use crate::pulse::{Pulse, SpanKind, Trace};
use crate::query::{Param, QuerySchema};
use crate::router::Router;
use crate::schema::{Data, MAX_PROBLEMS, Place, Problem, Type, parse_json};

/// Request line and headers, before any body is read.
pub struct Head<'a> {
    pub method: &'a Method,
    pub path: &'a str,
    pub query: &'a str,
    pub headers: &'a HeaderMap,
}

/// What a route accepts as a request body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyRule {
    /// Any body byte is a bad request.
    Forbidden,
    /// Up to the server's body limit.
    Allowed,
}

/// A request that passed routing, auth and validation.
#[derive(Debug)]
pub struct Call {
    route: usize,
    pub body: BodyRule,
    pub caller: Option<Caller>,
    /// Owned claims when authentication uses a live identity provider.
    pub identity: Option<Identity>,
    /// Query arguments in schema order.
    pub args: Vec<Value>,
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
    /// Checks the head. The refusal in `Err` is sent without reading the body.
    fn admit(&self, head: &Head<'_>) -> Result<Call, Response>;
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
    /// Get the optional process-local request sink used by the transport.
    fn pulse(&self) -> Option<&Arc<Pulse>> {
        None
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
    permission: Option<Box<str>>,
    path_params: Vec<Param>,
    query: QuerySchema,
    body: BodyRule,
    body_type: Option<Type>,
    tenants: Option<Arc<Tenants>>,
    gate: Option<Arc<Gate>>,
    essential: bool,
    keyed: bool,
    streams: bool,
    request: bool,
    raw_query: bool,
    operation: Operation,
}

impl Route {
    /// A route that answers with a Rust closure.
    pub fn new<F>(method: Method, path: &str, operation: F) -> Self
    where
        F: Fn(Call, Bytes) -> Reply + Send + Sync + 'static,
    {
        let body = if method == Method::GET {
            BodyRule::Forbidden
        } else {
            BodyRule::Allowed
        };
        Self {
            method,
            path: path.into(),
            auth: None,
            permission: None,
            path_params: Vec::new(),
            query: QuerySchema::default(),
            body,
            body_type: None,
            tenants: None,
            gate: None,
            essential: false,
            keyed: false,
            streams: false,
            request: false,
            raw_query: false,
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

    /// Requires the verified caller to hold this permission before dispatch.
    pub fn allow(mut self, permission: &str) -> Self {
        self.permission = Some(permission.into());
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
        })
    }

    /// Enable Pulse for transports serving this application.
    pub fn with_pulse(mut self, pulse: Arc<Pulse>) -> Self {
        self.pulse = Some(pulse);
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
    /// Order: path (404), method (405), credentials (401), permission (403), limits of the tenant
    /// (429) and the unit (503), path and query values (400), body type (415).
    fn admit(&self, head: &Head<'_>) -> Result<Call, Response> {
        self.admit_head(head, None, None)
    }

    fn admit_traced(
        &self,
        head: &Head<'_>,
        trace: &Arc<Trace>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
        self.admit_head(head, Some(trace), admission)
    }

    fn pulse(&self) -> Option<&Arc<Pulse>> {
        self.pulse.as_ref()
    }

    fn run(&self, mut call: Call, body: Bytes) -> Reply {
        let route = &self.routes[call.route];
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
}

impl App {
    fn admit_head(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response> {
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
        let route = &self.routes[index];
        if let Some(trace) = trace {
            trace.route(&route.path);
        }
        let security = trace.map(|trace| trace.span(SpanKind::Security, admission));
        let (caller, identity) = match &route.auth {
            None => (None, None),
            Some(auth) => {
                let unauthorized = || Response::from(Error::UnknownCaller);
                let token = bearer_token(head.headers).ok_or_else(unauthorized)?;
                match auth {
                    Bearer::Fixed(auth) => {
                        let caller = auth.verify(token).ok_or_else(unauthorized)?;
                        if route
                            .permission
                            .as_deref()
                            .is_some_and(|name| !auth.permits(caller, name))
                        {
                            return Err(Error::Forbidden.into());
                        }
                        (Some(caller), None)
                    }
                    Bearer::Identity(auth) => {
                        let identity = auth.verify(token).ok_or_else(unauthorized)?;
                        if route.permission.as_deref().is_some_and(|name| {
                            !identity
                                .permissions
                                .iter()
                                .any(|permission| permission == name)
                        }) {
                            return Err(Error::Forbidden.into());
                        }
                        (None, Some(identity))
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
        let mut permits = [None, None];
        if let Some(tenants) = &route.tenants {
            let permit = match (caller, &identity) {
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
        let _validation = trace.map(|trace| trace.span(SpanKind::Validation, admission));
        let mut problems = Vec::new();
        let raw_params = if route.request {
            path.clone()
        } else {
            Vec::new()
        };
        let path = path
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
        if route.body_type.is_some() && !is_json(head.headers) {
            return Err(Error::NotJson.into());
        }
        Ok(Call {
            route: index,
            body: route.body,
            caller,
            identity,
            args,
            path,
            data: None,
            events: route.streams && wants_events(head.headers),
            essential: route.essential,
            permits,
            key,
            trace: trace.cloned(),
            endpoint: None,
            request: route.request.then(|| {
                Box::new(RawRequest {
                    method: head.method.clone(),
                    path: head.path.into(),
                    query: head.query.into(),
                    headers: head.headers.clone(),
                    body: Bytes::new(),
                    params: raw_params,
                })
            }),
        })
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
