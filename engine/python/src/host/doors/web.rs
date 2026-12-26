//! Web paths that a module answers (`[[routes]]`). Each one is a route of the app:
//! the engine checks the request as for any route, then calls the service with the
//! verified caller as its asker, and answers with what the service says.

use std::sync::{Arc, Weak};

use bytes::Bytes;
use http::Method;
use pyo3::PyResult;
use v2_abi::Cell;
use v2_core::Error;
use v2_loader::{Holder, Set, WebRoute, close_handle, open_handle};
use v2_runtime::{Call, Reply, Route};
use v2_security::Authenticator;

use super::web_answer::{response_of, too_large};
use crate::errors::stop;
use crate::host::auth::FixedAuth;
use crate::host::modules;

/// The routes of the web paths, for the open set. They keep the set weakly.
pub(crate) fn routes(set: &Arc<Set>, specs: &[WebRoute], auth: &Arc<FixedAuth>) -> PyResult<Vec<Route>> {
    let mut routes = Vec::with_capacity(specs.len());
    for spec in specs {
        let service = modules::target(set, &spec.service, "")?;
        let method = method_of(spec)?;
        let spec = Arc::new(spec.clone());
        let weak = Arc::downgrade(set);
        let kept = auth.clone();
        let operation = {
            let spec = spec.clone();
            move |call: Call, _: Bytes| run(&weak, service, &spec, &kept, call)
        };
        let mut route = Route::new(method, &spec.path, operation).request(true).raw_query(true);
        if !spec.public {
            route = route.bearer(auth.clone());
        }
        routes.push(route);
    }
    Ok(routes)
}

/// Refuses what the app cannot run: a web path that an app route has too, two
/// module routes with one method and path, or a route that needs a caller when
/// the app has no tokens. `app_paths` are the paths of the app's routes.
pub(crate) fn check(specs: &[WebRoute], app_paths: &[&str], no_tokens: bool) -> PyResult<()> {
    for (at, spec) in specs.iter().enumerate() {
        let method = method_of(spec)?;
        if app_paths.contains(&spec.path.as_str()) {
            stop!(
                "{} {} is a route of module {} and also a route of the app. Give one of them another path.",
                method,
                spec.path,
                spec.service
            );
        }
        if specs[..at].iter().any(|one| one.path == spec.path && one.method == spec.method) {
            stop!("{} {} is declared more than once by the modules in use.", method, spec.path);
        }
        if !spec.public && no_tokens {
            stop!(
                "the module route {} {} needs a known caller, but the app has no tokens. Pass tokens in dev, or set public = true on the route.",
                method,
                spec.path
            );
        }
    }
    Ok(())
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

/// A text cell; a text too long for a cell is NULL, which the service sees as missing.
fn text(value: &str) -> Cell<'_> {
    Cell::text(value).unwrap_or(Cell::NULL)
}

/// Runs one module route: checks the size, builds the arguments and calls the service.
/// The arguments are `[method, path, query, LIST of [name, value], asker, body]`.
fn run(weak: &Weak<Set>, service: u32, spec: &WebRoute, auth: &FixedAuth, mut call: Call) -> Reply {
    let Some(set) = weak.upgrade() else {
        return Reply::Now(Error::Busy.into());
    };
    let Some(raw) = call.request.take() else {
        return Reply::Now(Error::Internal.into());
    };
    if raw.body.len() > spec.max_body {
        return Reply::Now(too_large());
    }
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
                depth: 0,
                until: None,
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
        for value in raw.headers.get_all(name.as_str()) {
            if let Ok(value) = value.to_str() {
                pairs.push([text(name), text(value)]);
            }
        }
    }
    let rows: Vec<Cell<'_>> = pairs.iter().map(|pair| Cell::list(pair).unwrap_or(Cell::NULL)).collect();
    let header_list = Cell::list(&rows).unwrap_or(Cell::NULL);
    let permissions: Vec<Cell<'_>> = member.map_or_else(Vec::new, |(_, _, names)| names.iter().map(|name| text(name)).collect());
    let permission_list = Cell::list(&permissions).unwrap_or(Cell::NULL);
    let asker_items = match (&lease, member) {
        (Some(lease), Some((tenant, user, _))) => [
            Cell::int(i64::try_from(lease.0).unwrap_or(i64::MAX)),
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
