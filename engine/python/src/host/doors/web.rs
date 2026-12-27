//! Web paths that a module answers (`[[routes]]`). Each one is a route of the app:
//! the engine checks the request as for any route, then calls the service with the
//! verified caller as its asker, and answers with what the service says.

use std::borrow::Cow;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::header::ORIGIN;
use http::{HeaderMap, Method};
use pyo3::PyResult;
use pyo3::exceptions::PyRuntimeError;
use v2_abi::Cell;
use v2_core::{Error, Tenants};
use v2_loader::{Holder, Set, WebRoute, close_handle, holds_flow, open_handle};
use v2_runtime::{Call, Reply, Route};
use v2_security::{Origins, RateStore, RouteRate, Twice, cookie_value, local_rates};

use super::web_answer::{failed, head_of, response_of};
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
        // The module answers a missing or wrong token itself, with its own words.
        if spec.public {
            route = route.optional();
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

/// The handle of the caller of one module route. It ends with the answer, or when the call is dropped.
struct Lease(u64);

impl Drop for Lease {
    fn drop(&mut self) {
        close_handle(self.0);
    }
}

/// The name a module asks for to learn that a request came from this computer.
const LOCAL: &str = "vector-local";

/// A text cell; a text too long for a cell is NULL, which the service sees as missing.
fn text(value: &str) -> Cell<'_> {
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
fn pairs<'a>(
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
    // The handle of the caller lasts as long as this call; it is the asker of the service.
    let lease = match &who {
        None => None,
        Some(who) => {
            let holder = Holder {
                who: who.clone(),
                depth: call.depth,
                // A body that flows may take long, so its calls get their own time.
                until: (!spec.body_flow).then(|| Instant::now() + deadline),
            };
            match open_handle(holder) {
                Some(handle) => Some(Lease(handle)),
                None => return Reply::Now(Error::Busy.into()),
            }
        }
    };
    let address = call.client.as_ref().map(ToString::to_string);
    let asks = spec.headers.iter().any(|name| name == LOCAL);
    let local = asks && super::pulse::local(call.address, &raw.headers);
    let pairs = match pairs(spec, &raw.headers, address.as_deref(), local) {
        Ok(pairs) => pairs,
        Err(error) => return Reply::Now(error.into()),
    };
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
    let permissions: Vec<Cell<'_>> = who.as_ref().map_or_else(Vec::new, |who| who.permissions().map(text).collect());
    let permission_list = Cell::list(&permissions).unwrap_or(Cell::NULL);
    let asker_items = match (&lease, &who) {
        (Some(lease), Some(who)) => Some([
            // A bit pattern, as `engine.call/1` reads it back: the top bit may be set.
            Cell::int(lease.0 as i64),
            text(who.tenant()),
            text(who.user()),
            permission_list,
            Cell::bool(who.limited()),
        ]),
        _ => None,
    };
    let asker = asker_items
        .as_ref()
        .and_then(|items| Cell::list(items).ok())
        .unwrap_or(Cell::NULL);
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
    let items = [
        text(raw.method.as_str()),
        text(&raw.path),
        text(&raw.query),
        header_list,
        asker,
        body,
        matched.unwrap_or(Cell::NULL),
    ];
    let Ok(args) = Cell::list(&items[..count]) else {
        return Reply::Now(Error::Internal.into());
    };
    let pending = set.call(service, &args);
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
            return response_of(answer, sets_cookies, head_only);
        }
        // The head is read from the answer before the flow takes it over.
        // Err: the answer was wrong. A 5xx that the module says is an answer.
        let head = match head_of(&answer, sets_cookies, head_only) {
            Ok(head) => head,
            Err(wrong) => return wrong,
        };
        // The flow keeps the caller of the request as long as it runs.
        let handle = lease.take().map(|lease| {
            let number = lease.0;
            std::mem::forget(lease);
            number
        });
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
            rate: None,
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
    fn only_the_engine_says_that_a_caller_is_local() {
        let mut spec = spec(&[], false);
        spec.headers = vec![LOCAL.into()];
        let sent = headers(&[("vector-local", "1")]);
        assert!(pairs(&spec, &sent, None, false).unwrap().is_empty());
        assert_eq!(pairs(&spec, &sent, None, true).unwrap().len(), 1);
    }
}
