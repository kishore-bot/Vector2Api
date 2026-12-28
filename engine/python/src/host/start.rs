//! Builds the server from the app and the values that were made at its start.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

use pyo3::prelude::*;
use pyo3::types::{PyTuple, PyType};
use v2_loader::Owned;
use v2_config::{ErrorShape, ServerSettings};
use v2_core::limits::Gate;
use v2_core::response_header;
use v2_runtime::App as Routes;
use v2_security::{CookieLogin, local_rates};
use v2_server::{Site, limits};
use v2_transport::{Listen, TcpPort};

use super::app::App;
use super::auth::{Door, FixedTokens};
use super::direct;
use super::hooked;
use super::made_paths;
use super::gated;
use super::doors::{About, AccessDoor, Rights, WebShared, WorkDoor, infos_of, web_routes};
use super::modules;
use super::remote::Carry;
use super::routes::{routes, tenants};
use super::states;
use super::net::Net;
use super::dpop;
use super::server::{Handler, Loop, Server, WorkSetup};
use super::steps::Steps;
use super::verify::ModuleAuth;
use super::work::Runnable;
use super::catches;
use crate::declare::Takes;
use super::workers::{Shared, Taken};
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

/// The services of the auth modules that say what an account may do today.
fn rights(app_of: &App) -> PyResult<Option<Arc<Rights>>> {
    let Some(plan) = app_of.modules.as_ref() else {
        return Ok(None);
    };
    let set = modules::current()?;
    let mut targets = Vec::new();
    for (module, service) in plan.rights() {
        match set.target_of(module, service) {
            Ok(target) => targets.push(target),
            Err(error) => stop!("{error}"),
        }
    }
    Ok(Rights::new(Arc::downgrade(&set), targets, plan.auth().len()).map(Arc::new))
}

/// The auth modules of the app, or else its fixed tokens.
fn door(py: Python<'_>, app_of: &App) -> PyResult<Door> {
    let plan = app_of.modules.as_ref();
    let Some(plan) = plan.filter(|plan| !plan.auth().is_empty()) else {
        let auth = Arc::new(FixedTokens::new(py, &app_of.tokens)?);
        let roles = app_of.roles.clone();
        return Ok(Door { auth, cookie: None, roles, origins: app_of.web.origins() });
    };
    let set = modules::current()?;
    let mut doors = Vec::with_capacity(plan.auth().len());
    for (module, service) in plan.auth() {
        match set.target_of(module, service) {
            Ok(target) => doors.push((module.as_str().into(), target)),
            Err(error) => stop!("{error}"),
        }
    }
    let cookie = plan.auth_cookie().map(|name| {
        Arc::new(CookieLogin {
            name: name.into(),
            origins: app_of.web.origins(),
        })
    });
    let auth = Arc::new(ModuleAuth::new(Arc::downgrade(&set), doors));
    let roles = app_of.roles.clone();
    Ok(Door { auth, cookie, roles, origins: app_of.web.origins() })
}

/// A way to a method with this permission that does not go through the age check
/// of a route: background work, and the step of a module whose route asks for
/// another permission or none.
fn unchecked<'a>(app_of: &'a App, permission: &str) -> Option<&'a str> {
    let named = |options: &[(String, Owned)]| {
        options.iter().any(|(key, value)| key == "allow" && matches!(value, Owned::Text(text) if text == permission))
    };
    let step = app_of.operations.iter().map(|(operation, _)| &**operation).find(|operation| {
        let door = operation.door.as_ref().is_some_and(|gated| named(&gated.options));
        door && operation.allow.as_deref() != Some(permission)
    });
    let work = app_of.works.iter().find(|work| named(&work.method.info.options));
    step.map(|operation| operation.name.as_str()).or_else(|| work.map(|work| work.method.info.name.as_str()))
}

/// `vector2.roles._plan.sets(access, permission)`, when the app has rules with `only`.
fn row_sets(py: Python<'_>, app_of: &App, permission: Option<&str>) -> PyResult<Option<Py<PyTuple>>> {
    let Some(access) = app_of.access.as_ref().filter(|_| app_of.row_rules) else {
        return Ok(None);
    };
    let plan = py.import("vector2.roles._plan")?;
    let sets = plan.call_method1("sets", (access.bind(py), permission))?;
    Ok(Some(sets.cast_into::<PyTuple>()?.unbind()))
}

/// `vector2._rights.audited`, which the `db` module sets when a model has `audit=True`.
fn audited(py: Python<'_>) -> PyResult<bool> {
    py.import("vector2._rights")?.getattr("audited")?.get_item(0)?.extract()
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
    listen: bool,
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
    // Stored roles are changed by the caller, so their module needs the asker too.
    let asks = app_of.stored.is_some()
        || app_of.modules.as_ref().is_some_and(modules::Plan::wants_caller);
    // Before the handlers are looked up: `.flow` goes on the objects.
    let states = states::bind(py, app_of, &values, asks)?;
    // Which handlers run in the scope of the modules. Decided here, after `on_open`
    // has loaded the `@db` functions, so no request looks at it again.
    let mut known = vec![None; values.len()];
    let mut wraps = Vec::with_capacity(app_of.reach.len());
    for reach in &app_of.reach {
        wraps.push(tools.is_some() && reach.calls_modules(py, &values, &mut known)?);
    }
    // The rule sets of `only` of a permission, looked up once, here. None in an
    // app without such rules, which then pays nothing.
    let sets_of = |permission: Option<&str>| row_sets(py, app_of, permission);
    // With audited models the `@db` calls need the caller, also in an app without
    // rules: an empty tuple of rule sets has the engine say it.
    let audited = app_of.modules.is_some() && audited(py)?;
    let with_caller = |sets: Option<Py<PyTuple>>| match sets {
        None if audited => Some(PyTuple::empty(py).unbind()),
        other => other,
    };
    // What a call to another service says about whose rules count. Only in a
    // service of a split app.
    let carry = |tag: String| {
        let deadline = app_of.limits.request_deadline;
        app_of.part.as_ref().map(|_| Arc::new(Carry { tag, deadline }))
    };
    let mut handlers = Vec::with_capacity(app_of.operations.len());
    let mut directs = Vec::with_capacity(app_of.operations.len());
    let takes: Vec<&Takes> = app_of.takes.iter().collect();
    let invalid = py.import("vector2.errors")?.getattr("Invalid")?.cast_into::<PyType>()?;
    // The routes whose refused requests Python answers, by their number.
    let mut answered = Vec::with_capacity(app_of.operations.len());
    let operations = app_of.operations.iter().zip(&wraps).zip(&app_of.reach);
    for (((operation, makers), &wrap), reach) in operations {
        let unit = values[app_of.units[operation.unit]].bind(py);
        let call = unit.getattr(&*operation.function)?;
        // A route with rules, guards or arounds is answered by Python.
        let ruled = operation.rules.is_some();
        let hooks = hooked::of(py, operation, &values)?;
        let hooked = hooks.is_some();
        let sets = sets_of(operation.allow.as_deref())?;
        // A unit that only asks a contract has nothing to wrap, and may forward.
        directs.push(match &tools {
            Some(tools) if !reach.flags && (wrap || reach.contract) && direct::barred(operation).is_none() => {
                direct::of(tools, operation, &call, sets.as_ref().map(|sets| sets.bind(py)))?
            }
            _ => None,
        });
        let waits = operation.is_async || operation.live();
        // A query has a body with QUERY, and is a read all the same.
        let reads = matches!(operation.method.as_str(), "GET" | "QUERY") && !operation.live();
        // A query that asks a contract gets a scope too, so that a `@command`
        // behind the contract is refused also when the unit itself has no `@db`.
        // The same holds for a guard of a command.
        let scope = wrap || tools.is_some() && reach.contract && (reads || hooked);
        // A session is open already when its handler fails: it ends by its close code.
        let catches = match operation.session {
            Some(_) => None,
            None => catches::table(py, &takes, app_of.unit_features[operation.unit]),
        };
        answered.push(catches.as_ref().is_some_and(|one| catches::takes_class(one, &invalid)));
        handlers.push(Handler {
            catches,
            operation: operation.clone(),
            makers: makers.clone(),
            // The rules run inside what modules put around a handler.
            wraps: ruled || operation.once || scope && (waits || hooked),
            // Also for the flows that a contract answers, which end with the request.
            calls: (tools.is_some() || app_of.flows.is_some()) && reach.contract && (waits || hooked),
            // A fresh permission is asked for the asker, also before a sync handler.
            asks: reach.flags || asks && (waits || hooked) || operation.rules.as_ref().is_some_and(|rules| rules.fresh),
            early: scope && reads && operation.needs.waits,
            hooks,
            sets: with_caller(sets),
            once: operation.once.then_some((app_of.limits.once_hours, app_of.limits.once_answer_bytes)),
            carry: carry(format!("route:{}", operation.allow.as_deref().unwrap_or_default())),
            call: call.unbind(),
            after: operation.after.as_slice().into(),
        });
    }
    let stored = app_of.modules.as_ref().is_some_and(|plan| plan.gives("storage.open/1"));
    for (operation, _) in &app_of.operations {
        if !stored && operation.out.as_ref().is_some_and(|out| out.download) {
            return Err(super::out::needs_storage(&operation.name));
        }
    }
    let inbox = Inbox::new(app_of.limits.max_queue)?;
    let door = door(py, app_of)?;
    let login_cookie = door.cookie.as_ref().map(|cookie| cookie.name.to_string());
    let tenants = tenants(&app_of.limits);
    let operations = app_of.operations.iter().map(|(operation, _)| &**operation);
    // Made at the first route with a rate, unless the workers share counters.
    let mut rates = taken.as_ref().and_then(|taken| taken.rates.clone());
    if let Some(server) = &app_of.shared_rates {
        rates = Some(server.over(rates.unwrap_or_else(local_rates))?);
    }
    // Before the routes: a marked route without its module stops the start.
    let (steps, gated) = gated::steps(app_of)?;
    let languages = app_of.web.languages()?;
    let mut routes = routes(
        operations,
        directs,
        steps,
        &inbox,
        &door,
        &tenants,
        &mut rates,
        &feature_gates(&app_of.unit_gates),
        app_of.limits.once_key,
        languages.as_ref(),
        &answered,
        app_of.limits.max_body_bytes,
    )?;
    // The web paths of the modules in use, after the app's own routes.
    if let Some(plan) = &app_of.modules {
        let set = modules::current()?;
        let shared = WebShared {
            door: &door,
            tenants: &tenants,
            deadline: app_of.limits.request_deadline,
            origins: app_of.web.origins(),
            patience: app_of.limits.write_timeout,
        };
        let paths = made_paths::all(app_of, plan, &set)?;
        routes.extend(web_routes(&set, &paths, &shared, &mut rates)?);
    }
    let mut headers = Vec::new();
    for (name, value) in &app_of.headers {
        match response_header(name, value) {
            Ok(header) => headers.push(header),
            Err(why) => stop!("vector.toml [security]: {name} {why}"),
        }
    }
    // `[security] fresh`: every route with that permission, also one of a module.
    for (name, seconds) in &app_of.fresh {
        let mut found = false;
        for route in &mut routes {
            found |= route.fresh_for(name, *seconds);
        }
        // A way in that the engine does not check for age must not stay open.
        if let Some(other) = unchecked(app_of, name) {
            stop!(
                "vector.toml [security]: fresh names {name:?}, and {other} asks for it in a way that cannot \
                 check the age of a login. Give it another permission, or call it through a route with allow="
            );
        }
        // A service of a split app has only its own routes.
        if !found && app_of.part.is_none() {
            stop!("vector.toml [security]: fresh names {name:?}, which no route asks for with allow=");
        }
    }
    let app = match Routes::new(routes) {
        Ok(app) => app,
        Err(error) => stop!("{error}"),
    };
    let app = match &app_of.answer {
        Some(form) => app.with_unrouted_form(form.clone()),
        None => app,
    };
    let mut app = app_of.web.apply(app, languages)?;
    if let Some(asked) = &app_of.dpop {
        let shared = taken.as_ref().and_then(|taken| taken.replay.clone());
        app = app.with_dpop(dpop::build(asked, shared)?);
    }
    let app = app
        .with_clock(v2_loader::test_now)
        .with_problem_details(app_of.server.errors == ErrorShape::Problem)
        .with_headers(headers);
    let app = Arc::new(app);
    let works: Vec<Runnable> = app_of
        .works
        .iter()
        .map(|one| {
            // Without `allow=` it is the app's own work: no rule counts.
            let allow = one.method.info.options.iter().find(|(name, _)| name == "allow");
            let allow = match allow {
                Some((_, Owned::Text(permission))) => Some(permission.as_str()),
                _ => None,
            };
            Ok(Runnable {
                method: one.method.clone(),
                makers: one.makers.clone(),
                calls: one.calls,
                sets: with_caller(sets_of(allow)?),
                carry: carry(allow.map_or_else(|| "own".into(), |one| format!("route:{one}"))),
            })
        })
        .collect::<PyResult<_>>()?;
    let afters = app_of
        .afters
        .iter()
        .map(|one| Runnable {
            method: one.method.clone(),
            makers: one.makers.clone(),
            calls: one.calls,
            // The app's own work: no rule of a permission counts.
            sets: with_caller(None),
            carry: carry("own".into()),
        })
        .collect();
    // The engine services of the modules answer with these routes, once they run.
    if let Some(engine) = modules::engine() {
        engine.bind_work(WorkDoor {
            list: works.iter().map(|one| one.method.info.clone()).collect(),
            inbox: Arc::downgrade(&inbox),
            seats: Gate::new(app_of.limits.max_work),
            roles: app_of.roles.clone(),
            rights: rights(app_of)?,
            gated,
        });
        if let (Some(code), Some(table)) = (&app_of.stored, &app_of.roles) {
            engine.bind_access(AccessDoor { table: table.clone(), code: code.clone() });
        }
        let infos = infos_of(app_of.operations.iter().map(|(operation, _)| &**operation));
        engine.bind_about(About {
            flavor: app_of.flavor.clone(),
            workers: app_of.server.workers,
            request_deadline: app_of.limits.request_deadline,
            max_body: app_of.limits.max_body_bytes,
            drain: app_of.limits.drain,
        });
        engine.bind(
            Arc::downgrade(&app),
            infos,
            app_of.limits.request_deadline,
        );
    }
    let server = app_of.settings(host, port);
    let (site, routes) = match listen {
        // The engine services keep the routes too: modules call them while they stop.
        true => (Some(site(app_of, &server, app.clone(), taken)?), Some(app)),
        false => (None, Some(app)),
    };
    // Its thread and runtime start now, so modules can call into the app in `ready`.
    let net = inbox.clone();
    let net = py.detach(move || Net::spawn(net))?;
    let faults: Vec<Runnable> = app_of
        .faults
        .iter()
        .map(|one| Runnable {
            method: one.method.clone(),
            makers: one.makers.clone(),
            calls: one.calls,
            sets: with_caller(None),
            carry: carry("own".into()),
        })
        .collect();
    let work = WorkSetup {
        works,
        faults,
        afters,
        asks,
        problem: app_of.server.errors == ErrorShape::Problem,
        drain: app_of.limits.drain,
        patience: app_of.limits.write_timeout,
        routes,
        flows: app_of.flows.clone(),
        states,
    };
    let mut made = Server::new(
        inbox,
        handlers,
        values,
        Loop::new(event_loop, stopped)?,
        app_of.limits.max_wait,
        app_of.limits.request_deadline,
        server.host,
        site,
        app_of.limits.slow_step,
        net,
        work,
    );
    let mut rules = (*app_of.answers).clone();
    rules.login_cookie = login_cookie;
    made.rules = Arc::new(rules);
    made.keys = app_of.keys.clone();
    Ok(made)
}

/// What the port serves. Reads the certificate, so it is only made for a port.
fn site(
    app_of: &App,
    server: &ServerSettings,
    app: Arc<Routes>,
    taken: Option<Taken>,
) -> PyResult<Site> {
    let config = app_of.config.lock().unwrap_or_else(PoisonError::into_inner);
    // Known limit: with several workers, `max_inflight` and the tenant limits
    // count per worker, not for the whole app. 1.0.0 has the same gap.
    let mut site = Site::new(&config, server, limits(&app_of.limits), app).map_err(from_core)?;
    if let Some(taken) = taken {
        site.listen = Listen::Shared(taken.udp, taken.seat);
        site.tcp = match taken.tcp {
            Some(tcp) => TcpPort::Shared(tcp),
            None => TcpPort::Off,
        };
    }
    Ok(site)
}
