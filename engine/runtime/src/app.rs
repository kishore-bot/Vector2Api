//! The application: a fixed set of routes, built once at startup.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::SystemTime;

use bytes::Bytes;
use http::StatusCode;
use http::header::VARY;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use v2_core::error::{invalid, problem_details};
use v2_core::parent::Parent;
use v2_core::pulse::{Pulse, SpanKind, Trace};
use v2_core::{ErrorForm, Response, etag};
use v2_router::Router;
use v2_schema::{Value, parse_json};
use v2_security::edge::Extra;
use v2_security::{Adaptive, Cors, Proxies, WriteRule, valid_permission};

use crate::admission::rate_refused;
use crate::dpop::Dpop;
use crate::grant::seconds;
use crate::media::accept_query;
use crate::request::{Call, Head, Waiting};
use crate::route::Route;
use crate::service::{Reply, Service};
use crate::session::{SessionRule, upgrade_needed};
use crate::web::{Asked, Compression, Languages, PendingEncode, gone_version};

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

/// The time of day. A test gives a moved one.
pub(crate) type Clock = fn() -> SystemTime;

/// An immutable set of routes, built once at startup.
pub struct App {
    pub(crate) router: Router,
    pub(crate) routes: Vec<Route>,
    pub(crate) pulse: Option<Arc<Pulse>>,
    /// The callers whose `traceparent` Pulse believes.
    pulse_trust: Option<Proxies>,
    pub(crate) problem_details: bool,
    pub(crate) headers: Vec<(HeaderName, HeaderValue)>,
    pub(crate) proxies: Option<Proxies>,
    pub(crate) cors: Option<Cors>,
    pub(crate) writes: Option<WriteRule>,
    /// Set when the app has bound tokens (DPoP).
    pub(crate) dpop: Option<Arc<Dpop>>,
    pub(crate) compression: Option<Compression>,
    pub(crate) languages: Option<Arc<Languages>>,
    pub(crate) finish_web: bool,
    /// The wrappers of errors; `Response::refusal` counts them from 1.
    forms: Vec<Arc<ErrorForm>>,
    /// The number of the wrapper of the app, for a path with no route.
    pub(crate) unrouted: u16,
    /// What the age of a login is measured with.
    pub(crate) clock: Clock,
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "App({} routes)", self.routes.len())
    }
}

impl App {
    pub fn new(mut routes: Vec<Route>) -> Result<Self, BuildError> {
        let mut router = Router::default();
        for (index, route) in routes.iter().enumerate() {
            if !valid_path(&route.path) {
                return Err(BuildError::BadPath(route.path.as_ref().into()));
            }
            if route
                .permission
                .as_deref()
                .is_some_and(|permission| route.auth.is_none() || !valid_permission(permission))
                || (route.login_age.is_some() && route.auth.is_none())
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
        let mut forms = Vec::new();
        for route in &mut routes {
            if let Some(form) = route.form.as_ref().and_then(|form| form.refusals.as_ref()) {
                route.refusal = number(&mut forms, form);
            }
        }
        // The wrapper of an error is put on in the last step, after the translation.
        let finish_web = !forms.is_empty();
        Ok(Self {
            router,
            routes,
            pulse: None,
            pulse_trust: None,
            problem_details: false,
            headers: Vec::new(),
            proxies: None,
            cors: None,
            writes: None,
            dpop: None,
            compression: None,
            languages: None,
            finish_web,
            forms,
            unrouted: 0,
            clock: SystemTime::now,
        })
    }

    /// Enable Pulse for transports serving this application.
    pub fn with_pulse(mut self, pulse: Arc<Pulse>) -> Self {
        pulse.declare(self.routes.iter().map(|route| (route.method.as_str(), &*route.path)));
        self.pulse = Some(pulse);
        self
    }

    /// Believe the `traceparent` of these socket peers.
    pub fn with_pulse_trust(mut self, trust: Proxies) -> Self {
        self.pulse_trust = Some(trust);
        self
    }

    /// What Pulse keeps of a request before its route is known.
    pub(crate) fn note_request(&self, trace: &Trace, head: &Head<'_>) {
        trace.method(head.method);
        let trusted = |peer: IpAddr| self.pulse_trust.as_ref().is_some_and(|trust| trust.trusts(peer.to_canonical()));
        if head.peer.is_some_and(trusted)
            && let Some(parent) = Parent::read(head.headers)
        {
            trace.parent(parent);
        }
    }

    /// Headers for every answer, such as the security headers.
    pub fn with_headers(mut self, headers: Vec<(HeaderName, HeaderValue)>) -> Self {
        self.headers = headers;
        self
    }

    /// Takes tokens that are bound to a key of the client (DPoP, RFC 9449). Call
    /// after [`App::with_cors`]: pages then may send and read its headers.
    pub fn with_dpop(mut self, dpop: Arc<Dpop>) -> Self {
        if let Some(cors) = &mut self.cors {
            cors.for_dpop();
        }
        self.dpop = Some(dpop);
        self
    }

    /// The proof of a request for tokens, unless its token proved a key already.
    pub(crate) fn asked_proof(
        &self,
        route: &Route,
        head: &Head<'_>,
        proven: Option<Box<str>>,
    ) -> Result<Option<Box<str>>, Response> {
        match &self.dpop {
            Some(dpop) if route.takes_proof && proven.is_none() => dpop.asking(head, seconds(self.clock)),
            _ => Ok(proven),
        }
    }

    /// Believe the forwarding header of these proxies.
    pub fn with_proxies(mut self, proxies: Proxies) -> Self {
        self.proxies = Some(proxies);
        self
    }

    pub(crate) fn client(&self, head: &Head<'_>) -> Option<IpAddr> {
        head.peer.map(|peer| match &self.proxies {
            Some(proxies) => proxies.client(peer, head.headers),
            None => peer.to_canonical(),
        })
    }

    /// The wrapper around the errors of a path that no route serves.
    pub fn with_unrouted_form(mut self, form: Arc<ErrorForm>) -> Self {
        self.unrouted = number(&mut self.forms, &form);
        self.finish_web = true;
        self
    }

    /// The answer of a module call as an HTTP client of route `index` would get
    /// it, with the values of its path. A test client asks for this.
    pub fn dress(&self, index: usize, path: &[Value], response: &mut Response) {
        let Some(route) = self.routes.get(index) else { return };
        if response.status.is_client_error() || response.status.is_server_error() {
            response.refusal = route.refusal;
            self.rewrap(response);
        } else if let Some(form) = &route.form {
            form.finish(response, path);
        }
    }

    /// Puts the error of a wrapped route into its form. Every other answer stays.
    pub fn rewrap(&self, response: &mut Response) {
        let number = std::mem::take(&mut response.refusal);
        let form = usize::from(number).checked_sub(1).and_then(|at| self.forms.get(at));
        if let Some(form) = form {
            form.apply(response);
        }
    }

    /// The clock of the app: the one that its modules have too.
    pub fn with_clock(mut self, clock: fn() -> SystemTime) -> Self {
        self.clock = clock;
        self
    }

    /// Use RFC 9457 for framework errors sent by the HTTP transports.
    pub fn with_problem_details(mut self, enabled: bool) -> Self {
        self.problem_details = enabled;
        self
    }
}

/// The number of a form, from 1. Equal forms share one.
fn number(forms: &mut Vec<Arc<ErrorForm>>, form: &Arc<ErrorForm>) -> u16 {
    let at = forms.iter().position(|one| one == form).unwrap_or_else(|| {
        forms.push(form.clone());
        forms.len() - 1
    });
    u16::try_from(at + 1).unwrap_or(0)
}

/// Whether a path starts with `/`, and each `{name}` fills a whole segment.
pub fn valid_path(path: &str) -> bool {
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
            problem_details(response)
        } else {
            response
        }
    }

    /// Order: path (404), method (405), credentials (401), permission (403), limits of the tenant
    /// (429) and the unit (503), path and query values (400), body type (415, or 400 for a
    /// QUERY that names none).
    fn admit(&self, head: &Head<'_>) -> Result<Call, Response> {
        self.admit_head(head, None, None)
    }

    fn refusal_of(&self, call: &Call) -> u16 {
        self.routes.get(call.route).map_or(0, |route| route.refusal)
    }

    fn has_sessions(&self) -> bool {
        self.routes.iter().any(|route| route.session.is_some())
    }

    fn open_session(&self, head: &Head<'_>) -> Result<(Call, Arc<SessionRule>), Response> {
        self.opening(head)
    }

    fn still_allowed(&self, head: &Head<'_>, known: bool) -> Result<(), Response> {
        self.rechecked(head, known)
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

    fn asked(&self, method: &Method, headers: &HeaderMap) -> Option<Asked> {
        self.asked_of(method, headers)
    }

    fn finish(&self, asked: Asked, response: &mut Response) -> Option<PendingEncode> {
        self.finish_answer(asked, response)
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
        // A module call gets the data alone, as the method gave it.
        let refusal = if call.depth == 0 { route.refusal } else { 0 };
        let form = route.form.clone().filter(|_| call.depth == 0);
        let path = match &form {
            Some(form) if form.needs_path() => call.path.clone(),
            _ => Vec::new(),
        };
        let check = call.rate_check.take();
        let jar = call.jar.clone();
        let reply = match &route.version {
            Some(version) if version.retired() => after(check, Reply::Now(gone_version())),
            _ => match (call.refusal.take(), &route.refused) {
                // Refused at admission; the answer is the app's.
                (Some(refusal), Some(refused)) => after(check, refused(call.identity.take(), call.access.take(), *refusal)),
                _ => run_route(route, call, body, check),
            },
        };
        let json_query = route.json_query();
        let version = route.version.as_deref().cloned();
        let vary = route.vary.clone();
        if !json_query
            && sample.is_none()
            && tag.is_none()
            && version.is_none()
            && form.is_none()
            && vary.is_none()
            && jar.is_none()
        {
            return reply;
        }
        let finish = move |mut response: Response| {
            if let Some(version) = &version {
                version.mark(&mut response);
            }
            if let Some(sample) = sample {
                sample.answered(response.status.is_success());
            }
            drop(permit);
            // Before the tag, which is that of what the client gets.
            if response.status.is_client_error() || response.status.is_server_error() {
                response.refusal = refusal;
            } else if let Some(form) = &form {
                form.finish(&mut response, &path);
            }
            let mut response = match &tag {
                Some(wanted) => etag::apply(response, wanted),
                None => response,
            };
            if let Some(jar) = &jar {
                jar.finish(&mut response);
            }
            // Also on a 304, which a cache matches in the same way.
            if let Some(vary) = &vary {
                response.headers.push((VARY, vary.clone()));
            }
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

fn run_route(route: &Route, mut call: Call, body: Bytes, check: Option<Waiting>) -> Reply {
    if route.session.is_some() && call.session.is_none() {
        return after(check, Reply::Now(upgrade_needed()));
    }
    if let Some(ty) = &route.body_type {
        let _validation = call
            .trace
            .as_ref()
            .map(|trace| trace.span(SpanKind::Validation, call.endpoint));
        match parse_json(ty, &body) {
            Ok(data) => call.data = Some(data),
            Err(problems) => {
                let response = invalid(&problems);
                let reply = match &route.refused {
                    Some(refused) if response.status == StatusCode::UNPROCESSABLE_ENTITY => {
                        refused(call.identity.take(), call.access.take(), response)
                    }
                    _ => Reply::Now(response),
                };
                return after(check, reply);
            }
        }
    }
    if let Some(raw) = call.request.as_deref_mut() {
        raw.body = body.clone();
    }
    let Some(check) = check else {
        return (route.operation)(call, body);
    };
    // The operation runs only when the count of the rate says so.
    let operation = route.operation.clone();
    Reply::Later(Box::pin(async move {
        if let Err(refusal) = check.0.await {
            return rate_refused(refusal);
        }
        match operation(call, body) {
            Reply::Now(response) => response,
            Reply::Later(work) => work.await,
        }
    }))
}

/// `reply`, or the refusal of a rate that another computer counts.
fn after(check: Option<Waiting>, reply: Reply) -> Reply {
    let Some(check) = check else { return reply };
    Reply::Later(Box::pin(async move {
        if let Err(refusal) = check.0.await {
            return rate_refused(refusal);
        }
        match reply {
            Reply::Now(response) => response,
            Reply::Later(work) => work.await,
        }
    }))
}

#[cfg(test)]
mod tests;
