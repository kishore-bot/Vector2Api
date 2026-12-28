//! Turns the operations of an application into routes of the engine.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use http::{Method, StatusCode};
use pyo3::PyResult;
use v2_config::LimitSettings;
use v2_core::limits::Gate;
use v2_core::{Response, TenantLimits, Tenants};
use v2_router::QuerySchema;
use v2_runtime::{Call, Languages, Reply, Route, SessionRule};
use v2_security::{RateStore, RouteRate, local_rates};

use super::auth::Door;
use super::verified;
use super::doors::Around;
use super::direct::{self, Direct};
use super::share::{self, Sharing};
use super::form_in::{self, Takes};
use crate::bridge::inbox::{Inbox, localized_operation, operation, raw_operation};
use crate::declare::{Operation, Source};
use crate::errors::stop;

/// The limits of each tenant, for all routes of the app and of its modules. Per
/// worker: with several workers, each one counts its own tenants. Tenants are
/// named by the callers, so up to 4096 names have a place.
pub(super) fn tenants(limits: &LimitSettings) -> Arc<Tenants> {
    let per_tenant = TenantLimits {
        inflight: limits.tenant_inflight,
        rate: limits.tenant_rate.map(|rate| (rate, limits.tenant_burst)),
    };
    Arc::new(Tenants::dynamic(per_tenant))
}

/// Where one route is, and what it does with equal reads.
struct At<'a> {
    method: Method,
    path: &'a str,
    number: usize,
    from: &'a Operation,
}

/// The step of a module around one route, and the limits it brings.
pub(super) struct Step {
    pub around: Around,
    pub max_body: Option<usize>,
    pub rate: Option<RouteRate>,
}

impl At<'_> {
    fn route(
        self,
        sharing: &Option<Arc<Sharing>>,
        run: impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static,
        step: Option<Around>,
    ) -> Route {
        let Self {
            method,
            path,
            number,
            from,
        } = self;
        let Some(sharing) = sharing else {
            return stepped(method, path, run, step);
        };
        let reads = matches!(from.method.as_str(), "GET" | "QUERY") && !from.live();
        // Outside the sharing: a shared read is paid by each client that gets it.
        match (from.share, reads) {
            (true, _) => stepped(method, path, share::read(sharing.clone(), number, run), step),
            (false, true) => stepped(method, path, run, step),
            (false, false) => stepped(method, path, share::write(sharing.clone(), run), step),
        }
    }
}

/// A route without Python whose module says that a value breaks a rule: the
/// `@on_error(Invalid)` method makes the answer.
fn asked_again(
    inbox: &Arc<Inbox>,
    number: usize,
    run: &impl Fn(Call, Bytes) -> Reply,
    call: Call,
    body: Bytes,
) -> Reply {
    let (identity, access) = (call.identity.clone(), call.access.clone());
    let inbox = inbox.clone();
    let answer = move |response: Response| match response.status {
        StatusCode::UNPROCESSABLE_ENTITY => inbox.refused(number, verified(identity, access), response),
        _ => Reply::Now(response),
    };
    match run(call, body) {
        Reply::Now(response) => answer(response),
        Reply::Later(work) => Reply::Later(Box::pin(async move {
            match answer(work.await) {
                Reply::Now(response) => response,
                Reply::Later(answered) => answered.await,
            }
        })),
    }
}

/// The route, with the step of a module around it when the handler is marked.
fn stepped(
    method: Method,
    path: &str,
    run: impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static,
    step: Option<Around>,
) -> Route {
    match step {
        None => Route::new(method, path, run),
        // The step reads the headers of the request.
        Some(step) => Route::new(method, path, step.around(Box::new(run))).request(true),
    }
}

/// One route for each operation. The number of a route is the number of its handler.
///
/// `directs` has the module call of each operation that needs no Python.
/// `counters` are the rate counters that the workers share. Without them each
/// process counts its own callers.
#[allow(clippy::too_many_arguments)] // Read once, at the start.
pub(super) fn routes<'a>(
    operations: impl Iterator<Item = &'a Operation>,
    directs: Vec<Option<Direct>>,
    steps: Vec<Option<Step>>,
    inbox: &Arc<Inbox>,
    door: &Door,
    tenants: &Arc<Tenants>,
    rates: &mut Option<Arc<dyn RateStore>>,
    // For each unit: the gate of its feature.
    features: &[Option<Arc<Gate>>],
    // `[limits] once_key`.
    max_key: usize,
    languages: Option<&Arc<Languages>>,
    // By the number of the route: Python answers what the engine refuses.
    answered: &[bool],
    // `[limits] max_body_bytes`.
    max_body_bytes: usize,
) -> PyResult<Vec<Route>> {
    let mut gates: HashMap<usize, Arc<Gate>> = HashMap::new();
    let mut routes = Vec::new();
    let operations: Vec<_> = operations.collect();
    // Only an app with `share=True` counts its writes.
    let sharing = operations.iter().any(|one| one.share).then(Arc::<Sharing>::default);
    for (((number, from), direct), step) in
        operations.into_iter().enumerate().zip(directs).zip(steps)
    {
        let (method, path) = (from.method.clone(), &from.path);
        let at = |method| At { method, path, number, from };
        let gated = step.is_some();
        let (around, max_body, rate) = match step {
            Some(step) => (Some(step.around), step.max_body, step.rate),
            None => (None, None, None),
        };
        let form = from.sources.iter().find_map(|source| match source {
            Source::Form(form) => Some(form.layout.clone()),
            _ => None,
        });
        let form_most = form.as_ref().map(|layout| layout.most(max_body_bytes));
        let route = if let Some(layout) = form {
            let languages = match from.takes_language() {
                true => languages.cloned(),
                false => None,
            };
            let answered = answered[number];
            let takes = Takes { inbox: inbox.clone(), number, layout, limit: max_body_bytes, answered, languages };
            at(method).route(&sharing, form_in::operation(takes), around).request(true).body_flow(true)
        } else if from.out.as_ref().is_some_and(|out| out.raw) {
            at(method).route(&sharing, raw_operation(inbox.clone(), number), around).request(true)
        } else if from.takes_language() {
            let Some(languages) = languages else {
                stop!("{} takes a Language. Add \"languages\" to [modules] use in vector.toml.", from.name);
            };
            let run = localized_operation(inbox.clone(), number, Some(languages.clone()));
            // One language never reads the headers.
            at(method).route(&sharing, run, around).request(languages.varies())
        } else {
            match direct {
                Some(direct) if answered[number] => {
                    let run = direct::operation(direct);
                    let inbox = inbox.clone();
                    let run = move |call: Call, body| asked_again(&inbox, number, &run, call, body);
                    at(method).route(&sharing, run, around)
                }
                Some(direct) => at(method).route(&sharing, direct::operation(direct), around),
                None => at(method).route(&sharing, operation(inbox.clone(), number), around),
            }
        };
        let route = match answered[number] {
            true => {
                let inbox = inbox.clone();
                route.on_refused(Arc::new(move |identity, access, response| {
                    inbox.refused(number, verified(identity, access), response)
                }))
            }
            false => route,
        };
        let mut route = route
            .path_params(from.path_params.clone())
            .query(QuerySchema::new(from.query_params.clone()))
            .json_body(from.body.clone())
            .essential(from.essential)
            .streams(from.streams)
            .etag(from.etag)
            .keyed(from.once)
            .max_key(max_key)
            .client(from.client)
            .tenants(tenants.clone());
        let cookies: Vec<String> = from.cookies().map(|shape| shape.name.clone()).collect();
        if !cookies.is_empty() {
            route = route.cookie_jar(&cookies, door.origins.clone());
        }
        if let Some(shape) = &from.session {
            let origins = door.origins.clone();
            route = route.session(SessionRule {
                input: shape.input.clone(),
                origins,
                protocols: Vec::new(),
            });
        }
        if let Some(version) = &from.version {
            route = route.version(version.clone());
        }
        // In front of the gate of the unit. A refusal there gives this place back.
        if let Some(gate) = features.get(from.unit).and_then(Option::as_ref) {
            route = route.outer_gate(gate.clone());
        }
        if let Some(most) = from.gate {
            let gate = gates.entry(from.unit).or_insert_with(|| Gate::new(most));
            route = route.gate(gate.clone());
        }
        if !from.public {
            route = door.guard(route);
        } else if gated {
            // The step takes a token when there is one: `allow=` of the module, and
            // who paid.
            route = door.guard(route).optional();
        }
        // Any content type, and a query that the handler reads itself.
        if from.out.as_ref().is_some_and(|out| out.raw) {
            route = route.raw_query(true);
            if from.method != Method::GET {
                route = route.raw_body();
            }
        }
        if from.out.as_ref().is_some_and(|out| out.file || out.download) {
            // The file is opened by what the request asks for, and a large one stays open.
            route = route.request(true).live_body();
        }
        if let Some(form) = from.answers.as_ref().and_then(|said| said.form()) {
            route = route.form(form);
        }
        if let Some(permission) = &from.allow {
            route = route.allow(permission);
        }
        if let Some(seconds) = from.fresh {
            route = route.fresh(seconds);
        }
        if let Some(most) = max_body.or(form_most) {
            route = route.max_body(most);
        }
        // The rate of the handler wins over the one of the module's step.
        if let Some(rate) = from.rate.or(rate) {
            route = route.caller_rate(rate, rates.get_or_insert_with(local_rates).clone());
        }
        if let Some(limit) = from.adaptive {
            route = route.adaptive_limit(limit);
        }
        routes.push(route);
    }
    Ok(routes)
}
