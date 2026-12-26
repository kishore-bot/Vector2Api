//! Builds the server from the app and the values that were made at its start.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

use pyo3::prelude::*;
use v2_config::ErrorShape;
use v2_core::limits::Gate;
use v2_core::response_header;
use v2_runtime::App as Routes;
use v2_server::{Site, limits};
use v2_transport::{Listen, TcpPort};

use super::app::App;
use super::auth::FixedAuth;
use super::direct;
use super::doors::{WebShared, infos_of, web_routes};
use super::make::Steps;
use super::modules;
use super::routes::{routes, tenants};
use super::server::{Handler, Loop, Server};
use super::workers::Shared;
use crate::bridge::inbox::Inbox;
use crate::declare::Tools;
use crate::errors::{from_core, stop};

/// One gate for all units of a feature, for each unit of the app.
fn feature_gates(units: &[Option<(u32, usize)>]) -> Vec<Option<Arc<Gate>>> {
    let mut gates: HashMap<u32, Arc<Gate>> = HashMap::new();
    let one = |unit: &Option<(u32, usize)>| {
        unit.map(|(feature, most)| {
            gates
                .entry(feature)
                .or_insert_with(|| Gate::new(most))
                .clone()
        })
    };
    units.iter().map(one).collect()
}

#[allow(clippy::too_many_arguments)] // What `vector2._loop` passes, and the app.
pub(super) fn server<'py>(
    app_of: &App,
    steps: &Bound<'py, Steps>,
    event_loop: &Bound<'py, PyAny>,
    stopped: Py<PyAny>,
    host: Option<String>,
    port: Option<u16>,
    shared: Option<Bound<'py, Shared>>,
) -> PyResult<Server> {
    let py = steps.py();
    let taken = shared
        .as_ref()
        .map(|shared| shared.get().take())
        .transpose()?;
    let values = std::mem::take(&mut *steps.get().made());
    // Without a module in use nothing can be direct, and nothing is looked up.
    let tools = app_of
        .modules
        .is_some()
        .then(|| Tools::new(py))
        .transpose()?;
    // Which handlers run in the scope of the modules. Decided here, after `on_open`
    // has loaded the `@db` functions, so no request looks at it again.
    let mut known = vec![None; values.len()];
    let mut wraps = Vec::with_capacity(app_of.reach.len());
    for reach in &app_of.reach {
        wraps.push(tools.is_some() && reach.calls_modules(py, &values, &mut known)?);
    }
    let asks = app_of
        .modules
        .as_ref()
        .is_some_and(modules::Plan::wants_caller);
    let mut handlers = Vec::with_capacity(app_of.operations.len());
    let mut directs = Vec::with_capacity(app_of.operations.len());
    let operations = app_of.operations.iter().zip(&wraps).zip(&app_of.reach);
    for (((operation, makers), &wrap), reach) in operations {
        let unit = values[app_of.units[operation.unit]].bind(py);
        let call = unit.getattr(&*operation.function)?;
        directs.push(match &tools {
            Some(tools) if wrap => direct::of(tools, operation, &call)?,
            _ => None,
        });
        handlers.push(Handler {
            operation: operation.clone(),
            makers: makers.clone(),
            wraps: wrap && (operation.is_async || operation.streams),
            calls: tools.is_some() && reach.contract && (operation.is_async || operation.streams),
            asks: asks && (operation.is_async || operation.streams),
            call: call.unbind(),
        });
    }
    let inbox = Inbox::new(app_of.limits.max_queue)?;
    let (auth, tenant_count) = FixedAuth::new(&app_of.tokens);
    let tenants = tenants(tenant_count, &app_of.limits);
    let callers = auth.objects(py)?;
    let auth = Arc::new(auth);
    let operations = app_of.operations.iter().map(|(operation, _)| &**operation);
    let counters = taken.as_ref().and_then(|taken| taken.rates.clone());
    let mut routes = routes(
        operations,
        directs,
        &inbox,
        auth.clone(),
        &tenants,
        counters,
        &feature_gates(&app_of.unit_gates),
    );
    // The web paths of the modules in use, after the app's own routes.
    if let Some(plan) = &app_of.modules {
        let set = modules::current()?;
        let shared = WebShared {
            auth: &auth,
            tenants: &tenants,
            deadline: app_of.limits.request_deadline,
        };
        routes.extend(web_routes(&set, plan.web_routes(), &shared)?);
    }
    let mut headers = Vec::new();
    for (name, value) in &app_of.headers {
        match response_header(name, value) {
            Ok(header) => headers.push(header),
            Err(why) => stop!("vector.toml [security]: {name} {why}"),
        }
    }
    let app = match Routes::new(routes) {
        Ok(app) => app,
        Err(error) => stop!("{error}"),
    };
    let app = app_of.web.apply(app)?;
    let app = app
        .with_problem_details(app_of.server.errors == ErrorShape::Problem)
        .with_headers(headers);
    let app = Arc::new(app);
    // The engine services of the modules answer with these routes, once they run.
    if let Some(engine) = modules::engine() {
        let infos = infos_of(app_of.operations.iter().map(|(operation, _)| &**operation));
        engine.bind(
            Arc::downgrade(&app),
            auth,
            infos,
            app_of.limits.request_deadline,
        );
    }
    let server = app_of.settings(host, port);
    let config = app_of.config.lock().unwrap_or_else(PoisonError::into_inner);
    // Known limit: with several workers, `max_inflight` and the tenant limits
    // count per worker, not for the whole app. 1.0.0 has the same gap.
    let mut site = Site::new(&config, &server, limits(&app_of.limits), app).map_err(from_core)?;
    if let Some(taken) = taken {
        site.listen = Listen::Shared(taken.udp, taken.seat);
        site.tcp = match taken.tcp {
            Some(tcp) => TcpPort::Shared(tcp),
            None => TcpPort::Off,
        };
    }
    Ok(Server::new(
        inbox,
        handlers,
        callers,
        values,
        Loop::new(event_loop, stopped)?,
        app_of.limits.max_wait,
        app_of.limits.request_deadline,
        server.host,
        site,
        app_of.limits.slow_step,
    ))
}
