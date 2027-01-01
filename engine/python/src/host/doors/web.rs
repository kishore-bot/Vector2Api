//! Web paths that a module answers (`[[routes]]`). Each one is a route of the app:
//! the engine checks the request as for any route, then calls the service with the
//! verified caller as its asker, and answers with what the service says.

use std::borrow::Cow;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::{AUTHORIZATION, ORIGIN};
use http::{HeaderMap, Method};
use pyo3::PyResult;
use pyo3::exceptions::PyRuntimeError;
use v2_abi::Cell;
use v2_core::{Error, Tenants};
use v2_loader::{Set, WebRoute, holds_flow};
use v2_runtime::{Call, Reply, Route};
use v2_security::{Origins, RateStore, RouteRate, Twice, cookie_value, local_rates};

use super::asker::{Lease, with_asker};
use super::web_answer::{failed, head_of, response_of, trailed};
use super::web_body;
use crate::host::auth::Door;
use crate::host::modules;
use crate::host::who::of_call;

/// What the routes of the web paths share with the app's routes.
pub(crate) struct Shared<'a> {
    pub door: &'a Door,
    /// The same counters as the app's routes, so one tenant has one set of limits.
    pub tenants: &'a Arc<Tenants>,
    /// `request_deadline`, for the calls a module makes back into the app.
    pub deadline: Duration,
    /// Who may send a cookie.
    pub origins: Arc<Origins>,
    /// `write_timeout`: how long a module waits to send to a slow client.
    pub patience: Duration,
}

/// The routes of the web paths, for the open set. They keep the set weakly.
pub(crate) fn routes(
    set: &Arc<Set>,
    specs: &[WebRoute],
    shared: &Shared<'_>,
    rates: &mut Option<Arc<dyn RateStore>>,
) -> PyResult<Vec<Route>> {
    let mut routes = Vec::with_capacity(specs.len());
    for spec in specs {
        let service = modules::target(set, &spec.service, "")?;
        if let Some(session) = &spec.session {
            routes.push(super::session_route::route(set, service, spec, session, shared));
            continue;
        }
        let method = method_of(spec)?;
        let spec = Arc::new(spec.clone());
        let weak = Arc::downgrade(set);
        let origins = shared.origins.clone();
        let deadline = shared.deadline;
        let operation = {
            let spec = spec.clone();
            move |call: Call, _: Bytes| run(&weak, service, &spec, &origins, deadline, call)
        };
        let mut route = Route::new(method, &spec.path, operation)
            .request(true)
            .raw_query(true)
            // A module may answer any of its routes with a flow as the body.
            .live_body()
            .client(spec.client)
            .body_flow(spec.body_flow)
            .max_body(spec.max_body)
            .tenants(shared.tenants.clone());
        if let Some(limit) = spec.rate {
            let Some(rate) = RouteRate::new(limit.requests, limit.seconds) else {
                return Err(PyRuntimeError::new_err("a module route has a rate of zero"));
            };
            route = route.caller_rate(rate, rates.get_or_insert_with(local_rates).clone());
        }
        route = shared.door.guard(route);
        if spec.dpop {
            route = route.takes_proof();
        }
        // The module answers a missing or wrong token itself, with its own words.
        if spec.public {
            route = route.optional();
        }
        if let Some(seconds) = spec.fresh {
            route = route.fresh(seconds);
        }
        routes.push(route);
    }
    Ok(routes)
}

fn method_of(spec: &WebRoute) -> PyResult<Method> {
    Method::from_bytes(spec.method.as_bytes()).map_err(|_| {
        PyRuntimeError::new_err(format!(
            "the module route method {} is not a method name. Use GET, POST and so on.",
            spec.method
        ))
    })
}

/// The name a module asks for to learn that a request came from this computer.
pub(super) const LOCAL: &str = "vector-local";
/// The name a module asks for to get what follows `Basic` in `Authorization`: the id and
/// the secret of a program. A bearer token never goes to a module.
const BASIC: &str = "vector-basic";
/// The name a module asks for to learn when the caller last signed in, in seconds
/// since 1970. Left out when the token does not say it.
const LOGIN_TIME: &str = "vector-login-time";

/// A text cell; a text too long for a cell is NULL, which the service sees as missing.
pub(super) fn text(value: &str) -> Cell<'_> {
    Cell::text(value).unwrap_or(Cell::NULL)
}

/// Whether a browser may make this request. A request that only reads always may.
/// A route that takes cookies needs an allowed `Origin` for every other method. One
/// that only sets them refuses a foreign one, so no other website can log a
/// browser in; a client that is no browser sends no `Origin`.
fn from_allowed_origin(spec: &WebRoute, origins: &Origins, method: &Method, headers: &HeaderMap) -> bool {
    if *method == Method::GET || *method == Method::HEAD || !spec.sets_cookies {
        return true;
    }
    if spec.cookies.is_empty() && !headers.contains_key(ORIGIN) {
        return true;
    }
    origins.allows(headers)
}

/// The headers that the route names, then its cookies as `cookie:NAME`, then the
/// client as `client:address`.
pub(super) fn pairs<'a>(
    spec: &'a WebRoute,
    headers: &'a HeaderMap,
    address: Option<&'a str>,
    local: bool,
) -> Result<Vec<(Cow<'a, str>, &'a str)>, Error> {
    let mut pairs = Vec::new();
    for name in &spec.headers {
        // Made by the engine, never read from the client: the caller is on this computer.
        if name == LOCAL {
            if local {
                pairs.push((Cow::from(LOCAL), "1"));
            }
            continue;
        }
        // Also made by the engine: a client that sends this name is not heard.
        if name == LOGIN_TIME {
            continue;
        }
        if name == BASIC {
            pairs.extend(basic_of(headers)?.map(|sent| (Cow::from(BASIC), sent)));
            continue;
        }
        for value in headers.get_all(name.as_str()) {
            // Refused, not left out: the module would take a broken `origin` for none.
            let value = value.to_str().map_err(|_| Error::BadRequest)?;
            pairs.push((Cow::from(name.as_str()), value));
        }
    }
    for name in &spec.cookies {
        match cookie_value(headers, name) {
            Ok(None) => {}
            Ok(Some(value)) => {
                let value = std::str::from_utf8(value).map_err(|_| Error::BadRequest)?;
                pairs.push((Cow::from(format!("cookie:{name}")), value));
            }
            Err(Twice) => return Err(Error::BadRequest),
        }
    }
    if let Some(address) = address {
        pairs.push((Cow::from("client:address"), address));
    }
    Ok(pairs)
}

/// What follows `Basic` in the one `Authorization` header (RFC 7617).
fn basic_of(headers: &HeaderMap) -> Result<Option<&str>, Error> {
    let mut all = headers.get_all(AUTHORIZATION).iter();
    let Some(value) = all.next() else { return Ok(None) };
    if all.next().is_some() {
        return Err(Error::BadRequest);
    }
    let value = value.to_str().map_err(|_| Error::BadRequest)?;
    let basic = value.split_once(' ').filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"));
    Ok(basic.map(|(_, sent)| sent.trim()))
}

/// Runs one module route: builds the arguments and calls the service. The arguments
/// are `[method, path, query, LIST of [name, value], asker, body]`, and for a
/// route with `mount` or a rest one more: `[entry, rest]`. For a route with
/// `body = "flow"` the body is an INT for `engine.body/1`.
fn run(
    weak: &Weak<Set>,
    service: u32,
    spec: &WebRoute,
    origins: &Origins,
    deadline: Duration,
    mut call: Call,
) -> Reply {
    let Some(set) = weak.upgrade() else {
        return Reply::Now(Error::Busy.into());
    };
    let Some(mut raw) = call.request.take() else {
        return Reply::Now(Error::Internal.into());
    };
    if !from_allowed_origin(spec, origins, &raw.method, &raw.headers) {
        return Reply::Now(Error::Forbidden.into());
    }
    let who = of_call(&mut call);
    // A body that flows may take long, so its calls get their own time.
    let until = (!spec.body_flow).then(|| Instant::now() + deadline);
    let Ok(lease) = Lease::of(who.as_ref(), call.depth, until) else {
        return Reply::Now(Error::Busy.into());
    };
    let address = call.client.as_ref().map(ToString::to_string);
    // Made by the engine, like `client:address`: no header can have a colon in its name.
    let proven = call.proven.take();
    let asks = spec.headers.iter().any(|name| name == LOCAL);
    let local = asks && super::pulse::local(call.address, &raw.headers);
    let mut pairs = match pairs(spec, &raw.headers, address.as_deref(), local) {
        Ok(pairs) => pairs,
        Err(error) => return Reply::Now(error.into()),
    };
    if let Some(jkt) = &proven {
        pairs.push((Cow::from("dpop:jkt"), jkt));
    }
    let signed_in = who.as_ref().and_then(|who| who.identity.authenticated()).map(|at| at.to_string());
    if let Some(at) = signed_in.as_deref().filter(|_| spec.headers.iter().any(|name| name == LOGIN_TIME)) {
        pairs.push((Cow::from(LOGIN_TIME), at));
    }
    // Every cell borrows something that lives until the call is made.
    // Only for a mounted route or one with a rest: `[entry, rest]` after the body.
    let rest = match spec.path.ends_with(":*}") {
        true => raw.params.last().map_or("", |rest| &**rest),
        false => "",
    };
    let matched = [text(&spec.entry), text(rest)];
    let matched = (spec.mount.is_some() || !rest.is_empty()).then(|| Cell::list(&matched).unwrap_or(Cell::NULL));
    let pairs: Vec<[Cell<'_>; 2]> = pairs.iter().map(|(name, value)| [text(name), text(value)]).collect();
    let rows: Vec<Cell<'_>> = pairs.iter().map(|pair| Cell::list(pair).unwrap_or(Cell::NULL)).collect();
    let header_list = Cell::list(&rows).unwrap_or(Cell::NULL);
    // In place of the body: the number of `engine.body/1`.
    let flowing = match spec.body_flow {
        true => match raw.pieces.take() {
            Some(pieces) => Some(super::body::register(pieces)),
            None => return Reply::Now(Error::Internal.into()),
        },
        false => None,
    };
    let body = match &flowing {
        Some(registered) => Cell::int(registered.0),
        None => Cell::bytes(&raw.body).unwrap_or(Cell::NULL),
    };
    // On the stack: a route without a rest passes the first six only.
    let count = 6 + usize::from(matched.is_some());
    let pending = with_asker(lease.as_ref(), who.as_ref(), |asker| {
        let items = [
            text(raw.method.as_str()),
            text(&raw.path),
            text(&raw.query),
            header_list,
            asker,
            body,
            matched.unwrap_or(Cell::NULL),
        ];
        Cell::list(&items[..count]).map(|args| set.call(service, &args))
    });
    let Ok(pending) = pending else {
        return Reply::Now(Error::Internal.into());
    };
    let sets_cookies = spec.sets_cookies;
    let trailers = spec.trailers;
    // Only an answer to HEAD may say the length of a body that it does not send.
    let head_only = raw.method == Method::HEAD;
    let tenant = who.as_ref().map(|who| who.tenant().to_owned());
    Reply::Later(Box::pin(async move {
        let _flowing = flowing;
        let mut lease = lease;
        let answer = match pending.await {
            Ok(answer) => answer,
            Err(error) => return failed(&error),
        };
        if !holds_flow(&answer) {
            return match trailers {
                true => trailed(answer),
                false => response_of(answer, sets_cookies, head_only),
            };
        }
        // The head is read from the answer before the flow takes it over.
        // Err: the answer was wrong. A 5xx that the module says is an answer.
        let head = match head_of(&answer, sets_cookies, head_only) {
            Ok(head) => head,
            Err(wrong) => return wrong,
        };
        // The flow keeps the caller of the request as long as it runs.
        let handle = lease.take().map(Lease::keep);
        match web_body::open(&set, service, answer, tenant.as_deref(), handle) {
            Ok(reader) => web_body::send(head, reader, trailers).await,
            Err(refused) => refused,
        }
    }))
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;

    use super::*;

    fn spec(cookies: &[&str], sets_cookies: bool) -> WebRoute {
        WebRoute {
            method: "POST".into(),
            path: "/a".into(),
            mount: None,
            body_flow: false,
            trailers: false,
            entry: String::new(),
            module: "a".into(),
            service: "a.web/1".into(),
            headers: vec!["x-shown".into()],
            public: true,
            max_body: 1,
            cookies: cookies.iter().map(|&name| name.into()).collect(),
            sets_cookies,
            client: true,
            dpop: false,
            fresh: None,
            rate: None,
            session: None,
        }
    }

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn a_write_with_cookies_needs_an_allowed_origin() {
        let origins = Origins::new(&["https://a.example".to_owned()]);
        let allowed = |spec: &WebRoute, method, origin: Option<&'static str>| {
            let pairs: Vec<_> = origin.map(|origin| ("origin", origin)).into_iter().collect();
            from_allowed_origin(spec, &origins, &method, &headers(&pairs))
        };
        let reads = spec(&["__Host-r"], true);
        assert!(!allowed(&reads, Method::POST, None));
        assert!(!allowed(&reads, Method::POST, Some("https://b.example")));
        assert!(allowed(&reads, Method::POST, Some("https://a.example")));
        assert!(allowed(&reads, Method::GET, None));
        let sets = spec(&[], true);
        assert!(allowed(&sets, Method::POST, None));
        assert!(!allowed(&sets, Method::POST, Some("https://b.example")));
        assert!(allowed(&spec(&[], false), Method::POST, Some("https://b.example")));
    }

    #[test]
    fn only_the_named_headers_and_cookies_are_given() {
        let spec = spec(&["__Host-r"], true);
        let sent = headers(&[
            ("x-shown", "1"),
            ("authorization", "Bearer t"),
            ("cookie", "__Host-r=v; __Host-access=t"),
        ]);
        let found = pairs(&spec, &sent, Some("192.0.2.1"), false).unwrap();
        let found: Vec<_> = found.iter().map(|(name, value)| (&**name, *value)).collect();
        assert_eq!(found, [("x-shown", "1"), ("cookie:__Host-r", "v"), ("client:address", "192.0.2.1")]);
        let twice = headers(&[("cookie", "__Host-r=v; __Host-r=w")]);
        assert_eq!(pairs(&spec, &twice, None, false).err(), Some(Error::BadRequest));
    }

    #[test]
    fn a_module_gets_the_secret_of_a_program_but_never_a_token() {
        let mut spec = spec(&[], false);
        spec.headers = vec![BASIC.into(), LOGIN_TIME.into()];
        let given = |sent: &[(&'static str, &'static str)]| {
            let sent = headers(sent);
            pairs(&spec, &sent, None, false).map(|found| found.iter().map(|(_, value)| (*value).to_owned()).collect::<Vec<_>>())
        };
        assert_eq!(given(&[("authorization", "basic YTpi")]), Ok(vec!["YTpi".to_owned()]));
        for other in ["Bearer t", "DPoP t", "Basic", "t"] {
            assert_eq!(given(&[("authorization", other)]), Ok(vec![]), "{other}");
        }
        assert_eq!(given(&[("vector-basic", "YTpi"), ("vector-login-time", "1")]), Ok(vec![]), "only the engine says it");
        assert_eq!(given(&[("authorization", "Basic YTpi"), ("authorization", "Basic YTpj")]), Err(Error::BadRequest));
    }

    #[test]
    fn only_the_engine_says_that_a_caller_is_local() {
        let mut spec = spec(&[], false);
        spec.headers = vec![LOCAL.into()];
        let sent = headers(&[("vector-local", "1")]);
        assert!(pairs(&spec, &sent, None, false).unwrap().is_empty());
        assert_eq!(pairs(&spec, &sent, None, true).unwrap().len(), 1);
    }
}
