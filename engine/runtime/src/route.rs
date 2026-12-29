//! One route: what it needs before it runs, and the operation it runs.

use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, StatusCode};
use v2_core::Response;
use v2_core::limits::{Gate, Tenants};
use v2_core::pulse::SpanKind;
use v2_router::{Origin, Param, QuerySchema};
use v2_schema::Type;
use v2_security::{
    Access, AccessTable, Adaptive, AdaptiveLimit, Authenticator, CallerRate, CookieLogin,
    Identity, IdentityAuthenticator, Origins, RateStore, RouteRate,
};

use crate::form::AnswerForm;
use crate::jar::CookieNames;
use crate::native::ListQuery;
use crate::request::{BodyRule, Call};
use crate::service::Reply;
use crate::session::SessionRule;
use crate::web::Version;

pub(crate) type Operation = Arc<dyn Fn(Call, Bytes) -> Reply + Send + Sync>;

/// Makes another answer to a request that was refused with 422, for an app that
/// words such answers itself. It gets who asks, and the answer of the engine.
pub type Refused = Arc<
    dyn Fn(Option<Arc<Identity>>, Option<Access>, Response) -> Reply + Send + Sync,
>;

pub(crate) enum Bearer {
    Fixed(Arc<dyn Authenticator>),
    Identity(Arc<dyn IdentityAuthenticator>),
}

pub struct Route {
    pub(crate) method: Method,
    pub(crate) path: Arc<str>,
    pub(crate) auth: Option<Bearer>,
    pub(crate) cookie: Option<Arc<CookieLogin>>,
    /// The session cookies that the handler may read and write.
    pub(crate) jar: Option<Arc<CookieNames>>,
    pub(crate) permission: Option<Box<str>>,
    /// Seconds: the login of the caller is at most this old.
    pub(crate) login_age: Option<u32>,
    pub(crate) access: Option<Arc<AccessTable>>,
    pub(crate) path_params: Vec<Param>,
    pub(crate) query: QuerySchema,
    /// What the answers of a query depend on: the headers and cookies it reads.
    pub(crate) vary: Option<HeaderValue>,
    pub(crate) body: BodyRule,
    pub(crate) body_type: Option<Type>,
    pub(crate) tenants: Option<Arc<Tenants>>,
    /// The gate of a group of routes, entered before `gate`.
    pub(crate) outer_gate: Option<Arc<Gate>>,
    pub(crate) gate: Option<Arc<Gate>>,
    pub(crate) caller_rate: Option<CallerRate>,
    pub(crate) adaptive: Option<Arc<Adaptive>>,
    pub(crate) essential: bool,
    /// The route takes a token when there is one, and answers without a caller otherwise.
    pub(crate) optional: bool,
    /// A request for tokens: it may bring a DPoP proof without a token.
    pub(crate) takes_proof: bool,
    /// The most body bytes of this route, never more than the server takes.
    pub(crate) max_body: usize,
    pub(crate) keyed: bool,
    /// The longest `Idempotency-Key` that a `keyed` route takes.
    pub(crate) max_key: usize,
    pub(crate) streams: bool,
    /// The answer may be a body that stays open, so it needs a live seat.
    pub(crate) live_body: bool,
    pub(crate) body_flow: bool,
    pub(crate) request: bool,
    pub(crate) raw_query: bool,
    pub(crate) etag: bool,
    /// `success=` and the wrapper; None for a plain 200.
    pub(crate) form: Option<Arc<AnswerForm>>,
    /// The number of the wrapper of its errors, given by the app.
    pub(crate) refusal: u16,
    pub(crate) client: bool,
    pub(crate) version: Option<Box<Version>>,
    pub(crate) session: Option<Arc<SessionRule>>,
    pub(crate) operation: Operation,
    /// None: a refused request gets the answer of the engine.
    pub(crate) refused: Option<Refused>,
}

impl Route {
    /// Who answers when the request of this route is refused with 422.
    pub fn on_refused(mut self, refused: Refused) -> Self {
        self.refused = Some(refused);
        self
    }

    /// The route reads and writes these cookies. A write that carries one needs
    /// an `Origin` of this server or of `origins`.
    pub fn cookie_jar(mut self, names: &[String], origins: Arc<Origins>) -> Self {
        self.jar = (!names.is_empty()).then(|| Arc::new(CookieNames::new(names, origins)));
        self
    }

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
            jar: None,
            permission: None,
            login_age: None,
            access: None,
            path_params: Vec::new(),
            query: QuerySchema::default(),
            vary: None,
            body,
            body_type: None,
            tenants: None,
            outer_gate: None,
            gate: None,
            caller_rate: None,
            adaptive: None,
            essential: false,
            optional: false,
            takes_proof: false,
            max_body: usize::MAX,
            keyed: false,
            max_key: crate::idempotency::MAX_KEY,
            streams: false,
            live_body: false,
            body_flow: false,
            request: false,
            raw_query: false,
            etag: false,
            form: None,
            refusal: 0,
            client: false,
            version: None,
            session: None,
            operation: Arc::new(operation),
            refused: None,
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

    /// On a route with `identity_bearer`: takes a token when there is one that works,
    /// and gives no caller otherwise. The service answers the refusal itself, such as
    /// a 401. A token that cannot be judged now is still a 503.
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    /// An answer of this route with a body in parts takes a seat of `max_live`,
    /// the same one as an event stream, with the same share for one client.
    pub fn live_body(mut self) -> Self {
        self.live_body = true;
        self
    }

    /// The body is not read before the route runs; it reads it in pieces
    /// ([`RawRequest::pieces`](crate::RawRequest)). Only the limit of this route
    /// counts for it, not the one of the server. Needs `request`.
    pub fn body_flow(mut self, flow: bool) -> Self {
        self.body_flow = flow;
        self
    }

    /// Takes a body of at most `most` bytes. The limit of the server still counts.
    pub fn max_body(mut self, most: usize) -> Self {
        self.max_body = most;
        self
    }

    /// The route gives tokens: a DPoP proof that comes with a request is checked
    /// here, and the thumbprint of its key is in [`Call::proven`].
    pub fn takes_proof(mut self) -> Self {
        self.takes_proof = true;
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

    /// The login of the caller is at most `seconds` old, or the answer is 401
    /// with `insufficient_user_authentication`. A numbered caller never passes.
    pub fn fresh(mut self, seconds: u32) -> Self {
        // Two places may ask: the stricter one counts.
        self.login_age = Some(self.login_age.map_or(seconds, |other| other.min(seconds)));
        self
    }

    /// The same, only for a route whose `allow` is this permission. `true`: it was.
    pub fn fresh_for(&mut self, permission: &str, seconds: u32) -> bool {
        let asked = self.permission.as_deref() == Some(permission);
        if asked {
            self.login_age = Some(self.login_age.map_or(seconds, |other| other.min(seconds)));
        }
        asked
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

    /// A second gate in front of `gate`, for a group that holds several of them.
    pub fn outer_gate(mut self, gate: Arc<Gate>) -> Self {
        self.outer_gate = Some(gate);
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

    /// A live session: the route answers only an upgrade, and runs once for it
    /// with `Call::session`. Any other request gets 426.
    pub fn session(mut self, rule: SessionRule) -> Self {
        self.session = Some(Arc::new(rule));
        self
    }

    /// Reads the `Idempotency-Key` header into `Call::key`.
    pub fn keyed(mut self, keyed: bool) -> Self {
        self.keyed = keyed;
        self
    }

    /// A key of a `keyed` route has at most `most` bytes, 1 to [`MAX_KEY`](crate::MAX_KEY).
    /// A longer one is a 400.
    pub fn max_key(mut self, most: usize) -> Self {
        self.max_key = most.clamp(1, crate::idempotency::MAX_KEY);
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

    /// The body is taken as bytes of any type, and not read as JSON. After
    /// `json_body`.
    pub fn raw_body(mut self) -> Self {
        self.body = BodyRule::Allowed;
        self
    }

    /// Answers carry an `ETag`, and a request that has it gets 304.
    pub fn etag(mut self, etag: bool) -> Self {
        self.etag = etag;
        self
    }

    /// The status, headers and wrapper of its answers.
    pub fn form(mut self, form: Arc<AnswerForm>) -> Self {
        self.form = Some(form);
        self
    }

    /// The operation reads who the client is.
    pub fn client(mut self, client: bool) -> Self {
        self.client = client;
        self
    }

    /// The route of a dated API version: its answers say so, and it answers 410
    /// from the sunset day on.
    pub fn version(mut self, version: Version) -> Self {
        self.version = Some(Box::new(version));
        self
    }

    /// Types of the `{name}` path parts in order. Without one, a part is text.
    pub fn path_params(mut self, params: Vec<Param>) -> Self {
        self.path_params = params;
        self
    }

    pub fn query(mut self, schema: QuerySchema) -> Self {
        let reads = self.method == Method::GET || self.method == Method::QUERY;
        if reads && schema.has_head() {
            let mut names: Vec<&str> = Vec::new();
            for param in schema.head() {
                let name = match param.origin() {
                    Origin::Header(name) => name.as_str(),
                    _ => "cookie",
                };
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            // Header names are visible ASCII, so the line can be made.
            self.vary = HeaderValue::from_str(&names.join(", ")).ok();
        }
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
    pub(crate) fn json_query(&self) -> bool {
        self.method == Method::QUERY && self.body_type.is_some()
    }
}
