//! Web paths that a module answers (`[[routes]]`). Each one is a route of the app:
//! the engine checks the request as for any route, then calls the service with the
//! verified caller as its asker, and answers with what the service says.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::Method;
use pyo3::PyResult;
use v2_abi::Cell;
use v2_core::{Error, Tenants};
use v2_loader::{Holder, Set, WebRoute, close_handle, open_handle};
use v2_runtime::{Call, Reply, Route};
use v2_security::Authenticator;

use super::web_answer::response_of;
use crate::host::auth::FixedAuth;
use crate::host::modules;

/// What the routes of the web paths share with the app's routes.
pub(crate) struct Shared<'a> {
    pub auth: &'a Arc<FixedAuth>,
    /// The same counters as the app's routes, so one tenant has one set of limits.
    pub tenants: &'a Arc<Tenants>,
    /// `request_deadline`, for the calls a module makes back into the app.
    pub deadline: Duration,
}

/// The routes of the web paths, for the open set. They keep the set weakly.
pub(crate) fn routes(set: &Arc<Set>, specs: &[WebRoute], shared: &Shared<'_>) -> PyResult<Vec<Route>> {
    let mut routes = Vec::with_capacity(specs.len());
    for spec in specs {
        let service = modules::target(set, &spec.service, "")?;
        let method = method_of(spec)?;
        let spec = Arc::new(spec.clone());
        let weak = Arc::downgrade(set);
        let kept = shared.auth.clone();
        let deadline = shared.deadline;
        let operation = {
            let spec = spec.clone();
            move |call: Call, _: Bytes| run(&weak, service, &spec, &kept, deadline, call)
        };
        let route = Route::new(method, &spec.path, operation)
            .request(true)
            .raw_query(true)
            .max_body(spec.max_body)
            .tenants(shared.tenants.clone());
        routes.push(match spec.public {
            // The module answers a missing or wrong token itself, with its own words.
            true => route.optional_bearer(shared.auth.clone()),
            false => route.bearer(shared.auth.clone()),
        });
    }
    Ok(routes)
}

fn method_of(spec: &WebRoute) -> PyResult<Method> {
    Method::from_bytes(spec.method.as_bytes()).map_err(|_| {
        pyo3::exceptions::PyRuntimeError::new_err(format!(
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

/// Runs one module route: builds the arguments and calls the service. The arguments
/// are `[method, path, query, LIST of [name, value], asker, body]`.
fn run(
    weak: &Weak<Set>,
    service: u32,
    spec: &WebRoute,
    auth: &FixedAuth,
    deadline: Duration,
    mut call: Call,
) -> Reply {
    let Some(set) = weak.upgrade() else {
        return Reply::Now(Error::Busy.into());
    };
    let Some(raw) = call.request.take() else {
        return Reply::Now(Error::Internal.into());
    };
    let caller = call.caller;
    let member = match caller {
        None => None,
        Some(caller) => match auth.member(caller) {
            Some(member) => Some(member),
            None => return Reply::Now(Error::Forbidden.into()),
        },
    };
    // The handle of the caller lasts as long as this call; it is the asker of the service.
    let lease = match (caller, member) {
        (Some(caller), Some((tenant, user, permissions))) => {
            let holder = Holder {
                caller: caller.id,
                tenant: tenant.to_owned(),
                user: user.to_owned(),
                permissions: permissions.to_vec(),
                depth: call.depth,
                until: Some(Instant::now() + deadline),
            };
            match open_handle(holder) {
                Some(handle) => Some(Lease(handle)),
                None => return Reply::Now(Error::Busy.into()),
            }
        }
        _ => None,
    };
    // Every cell borrows something that lives until the call is made.
    let mut pairs: Vec<[Cell<'_>; 2]> = Vec::new();
    for name in &spec.headers {
        // Made by the engine, never read from the client: the caller is on this computer.
        if name == LOCAL {
            if super::pulse::local(call.address, &raw.headers) {
                pairs.push([text(LOCAL), text("1")]);
            }
            continue;
        }
        for value in raw.headers.get_all(name.as_str()) {
            // Refused, not left out: the module would take a broken `origin` for none.
            let Ok(value) = value.to_str() else {
                return Reply::Now(Error::BadRequest.into());
            };
            pairs.push([text(name), text(value)]);
        }
    }
    let rows: Vec<Cell<'_>> = pairs.iter().map(|pair| Cell::list(pair).unwrap_or(Cell::NULL)).collect();
    let header_list = Cell::list(&rows).unwrap_or(Cell::NULL);
    let permissions: Vec<Cell<'_>> = member.map_or_else(Vec::new, |(_, _, names)| names.iter().map(|name| text(name)).collect());
    let permission_list = Cell::list(&permissions).unwrap_or(Cell::NULL);
    let asker_items = match (&lease, member) {
        (Some(lease), Some((tenant, user, _))) => [
            // A bit pattern, as `engine.call/1` reads it back: the top bit may be set.
            Cell::int(lease.0 as i64),
            text(tenant),
            text(user),
            permission_list,
        ],
        _ => [Cell::NULL, Cell::NULL, Cell::NULL, Cell::NULL],
    };
    let asker = if lease.is_some() {
        Cell::list(&asker_items).unwrap_or(Cell::NULL)
    } else {
        Cell::NULL
    };
    let items = [
        text(raw.method.as_str()),
        text(&raw.path),
        text(&raw.query),
        header_list,
        asker,
        Cell::bytes(&raw.body).unwrap_or(Cell::NULL),
    ];
    let Ok(args) = Cell::list(&items) else {
        return Reply::Now(Error::Internal.into());
    };
    let pending = set.call(service, &args);
    Reply::Later(Box::pin(async move {
        let _lease = lease;
        response_of(pending.await)
    }))
}
