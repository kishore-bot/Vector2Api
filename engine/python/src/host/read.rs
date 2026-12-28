//! Reads the application: its features, its wiring, its routes and its
//! settings. A wrong one is refused with a message that says what to change.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use v2_config::{Config, FLAVOR_VARIABLE, LimitSettings, Shape};
use v2_inject::{From, Graph, Kind, Provider, Step};
use v2_router::Origin;

use super::app::{App, SEALED};
use super::atlas;
use super::dpop;
use super::checks::{check_borders, feature_chains, refuse_hooked_contracts};
use super::doors::check_web;
use super::events_list;
use super::make::makers;
use super::make::Maker;
use super::modules;
use super::shared_cache::SharedRates;
use super::reach::{self, Reach};
use super::remote::{self, Part};
use super::personal;
use super::states;
use super::web::Web;
use super::work::Runnable;
use crate::checking;
use crate::circles;
use crate::declare::{
    answers_tables, check_error_classes, forgotten, Access, After, Chain, Collected, Features, PyWorld, Tools, UNIT, UnitMark, WorkArg,
    Naming, WorkDraft, Operation, app_wrapper, caller_globals, collect_after, collect_work, compile, forgotten_after,
    find_givers, hooks_of_start, module_of, own, type_name,
};
use crate::errors::{from_core, stop};
use crate::values::Caller;

#[allow(clippy::too_many_arguments)] // The keywords of `App`.
pub(super) fn app<'py>(
    arguments: &Bound<'py, PyTuple>,
    provide: Option<&Bound<'py, PyAny>>,
    replace: Option<&Bound<'py, PyAny>>,
    tokens: Option<&Bound<'py, PyDict>>,
    config: Option<&str>,
    (guards, around): (Option<&Bound<'py, PyAny>>, Option<&Bound<'py, PyAny>>),
    answer: Option<&Bound<'py, PyAny>>,
    json_names: Option<&str>,
) -> PyResult<App> {
    let py = arguments.py();
    let flavor = std::env::var(FLAVOR_VARIABLE).unwrap_or_else(|_| "dev".into());
    let config = match config {
        Some(text) => Config::of_text(text, &flavor),
        None => Config::open(&folder_of_caller(py)?, &flavor, SEALED.load(Relaxed)),
    };
    let mut config = config.map_err(from_core)?;
    // Before the graph: the modules add their objects to it.
    let modules = modules::Plan::read(py, &mut config)?;
    let tokens = read_tokens(tokens, &flavor)?;
    let auth_module = modules.as_ref().and_then(|plan| plan.auth().first());
    if let Some((module, _)) = auth_module
        && !tokens.is_empty()
    {
        stop!(
            "tokens= and the module {module} both say who a caller is. Remove tokens=, or remove \
             {module} from [modules] use."
        );
    }
    let has_callers = !tokens.is_empty() || auth_module.is_some();

    let (features, units, services) = Features::read(arguments)?;
    let beside = services.iter().filter(|one| features.listing(one).is_none());
    let named = listed(provide)?;
    let direct: HashSet<usize> = beside.chain(&named).map(|one| one.as_ptr() as usize).collect();
    // Read before the graph, which keeps the rules between features.
    let shape = config.shape().map_err(from_core)?;
    let shape = shape.unwrap_or(match features.list.is_empty() {
        true => Shape::Monolith,
        false => Shape::Modular,
    });

    let mut part = remote::part(&mut config, shape, &features)?;
    if part.is_some() && !modules.as_ref().is_some_and(|plan| plan.uses("remote")) {
        stop!("a split app needs the module remote. Run: vector2 install remote");
    }
    check_needs(&features, &mut config, part.as_ref())?;
    let apart = shape != Shape::Monolith;
    let folder = folder_of_caller(py)?;
    // Warnings about circles are for the developer only.
    let looking = flavor == "dev" || checking::active();
    if looking && shape == Shape::Services {
        circles::services(&features, &config.services().map_err(from_core)?, &folder)?;
    }
    check_borders(py, &features, &folder, &flavor, apart)?;
    // Before the models can stop the start, so that both are told.
    if checking::active() && modules.as_ref().is_some_and(|plan| plan.uses("userdata")) {
        personal::unmarked(py, &folder)?;
    }
    circles::models(py, &folder, looking)?;

    // An error class that would answer wrongly is refused before anything runs.
    check_error_classes(py)?;
    let tools = Tools::new(py)?;
    let installed = |name: &str| modules.as_ref().is_some_and(|plan| plan.uses(name));
    let provided = modules.as_ref().map(|plan| plan.provided().to_vec());
    let provided = provided.unwrap_or_default();
    let (mut provide, mut replace) = (listed(provide)?, listed(replace)?);
    let replaced_some = !replace.is_empty();
    let everywhere = Chain::read(&tools, "App", guards, around)?;
    let by_feature = feature_chains(&tools, &features)?;
    let access = Access::read(&tools, &provide, &replace, &units, installed("roles"))?;
    let (contracts, replaced) = find_givers(
        &tools,
        &features,
        &flavor,
        &services,
        &units,
        &mut provide,
        &mut replace,
    )?;
    refuse_hooked_contracts(&contracts, &features, &by_feature)?;
    // A service makes the units and services of its own features, and of none else.
    let mut contracts = contracts;
    let (mut units, mut services) = (units, services);
    if let Some(part) = &part {
        let here = |class: &Bound<'py, PyAny>| {
            let feature = features.of(class, &module_of(class));
            feature.is_none_or(|at| part.has(&features.list[at as usize].get().name))
        };
        units.retain(here);
        services.retain(here);
        for given in contracts.values_mut() {
            let Some(at) = given.giver.feature else {
                continue;
            };
            let feature = &features.list[at as usize].get().name;
            match part.has(feature) {
                // Listed or not, it is made: other services ask it.
                true => {
                    let class = &given.giver.class;
                    if !services.iter().any(|one| one.is(class)) {
                        services.push(class.clone());
                    }
                }
                false => given.remote = part.service_of(feature).map(String::from),
            }
        }
    }
    let mut world = PyWorld::new(&tools, config, provided, features);
    world.contracts = contracts;
    world.flows.stored = installed("events");
    world.flags = installed("flags");
    let providers = units.iter().map(|unit| world.describe(unit));
    let providers = providers.collect::<PyResult<Vec<_>>>()?;
    let (mut provide, replace) = (
        described(&mut world, &provide)?,
        described(&mut world, &replace)?,
    );
    // The services that features list are part of the app, asked for or not.
    for service in &services {
        if replaced.iter().any(|class| class.is(service)) {
            continue;
        }
        let service = world.describe(service)?;
        let flavors = service.flavors.as_ref();
        let used = flavors.is_none_or(|names| names.contains(&flavor));
        if used && !provide.iter().any(|other| other.source == service.source) {
            provide.push(service);
        }
    }
    // A rule is made like a service: its attributes are injected.
    for rule in access.rules() {
        let rule = world.describe(&rule.class)?;
        if !provide.iter().any(|other| other.source == rule.source) {
            provide.push(rule);
        }
    }
    // The chain of the app and of the feature of each unit; the unit adds its own.
    let outer: Vec<_> = providers
        .iter()
        .map(|unit| match unit.feature {
            Some(feature) => everywhere.then(&by_feature[feature as usize]),
            None => everywhere.clone(),
        })
        .collect();
    // A guard and an around are made like a service: their attributes are injected.
    let mut hooked = everywhere.clone();
    for chain in &by_feature {
        hooked = hooked.then(chain);
    }
    for unit in &units {
        let mark: UnitMark<'py> = own(unit, UNIT)?.expect("a unit has its mark").extract()?;
        let name = type_name(unit);
        let chain = Chain::read(&tools, &name, Some(&mark.guards), Some(&mark.around))?;
        hooked = hooked.then(&chain);
    }
    for class in hooked.guards.iter().chain(&hooked.arounds) {
        let made = world.describe(class)?;
        if !provide.iter().any(|other| other.source == made.source) {
            provide.push(made);
        }
    }
    // `answer=` of the feature of each unit, or of the app.
    let wrappers: Vec<_> = providers
        .iter()
        .map(|unit| {
            let feature = unit.feature.and_then(|at| world.features.list[at as usize].get().answer.as_ref());
            feature.map(|one| one.bind(py).clone()).or_else(|| answer.cloned())
        })
        .collect();
    Naming::read(json_names, "App")?;
    let mut names_of = Vec::new();
    for unit in &providers {
        let feature = unit.feature.and_then(|at| world.features.list[at as usize].get().json_names.clone());
        if let Some(said) = &feature {
            Naming::read(Some(said), "a Feature")?;
        }
        names_of.push(feature.or_else(|| json_names.map(str::to_owned)));
    }
    let units: Vec<_> = providers.iter().cloned().zip(units).collect();

    let unit_features: Vec<_> = units.iter().map(|(unit, _)| unit.feature).collect();
    let (plan, operations, collected, drafts_of_after) = {
        let mut graph = match Graph::new(&mut world, &flavor, providers, provide, replace) {
            Ok(graph) => graph,
            Err(error) => return Err(world.failed.take().unwrap_or_else(|| from_core(error))),
        };
        if shape == Shape::Monolith {
            graph.allow_direct();
        }
        // Docstrings and answer types: for modules, and for `explain`.
        let describe = modules.is_some() || atlas::wanted();
        let drafts = compile(&tools, &mut graph, &units, describe, &access, &outer, &wrappers, &names_of)?;
        let collected = collect_work(&tools, &mut graph, &units, &installed, &direct)?;
        let after = collect_after(&tools, &mut graph, &units, &drafts)?;
        let plan = match graph.finish() {
            Ok(plan) => plan,
            Err(error) => {
                let classes = circles::classes(world.sources.iter().map(|one| &one.object));
                circles::refuse(std::mem::take(&mut world.circles), &classes, &folder)?;
                return Err(from_core(error));
            }
        };
        let finished = drafts.into_iter().map(|draft| draft.finish(&plan));
        let mut operations = finished.collect::<PyResult<Vec<_>>>()?;
        if flavor == "dev" {
            operations.iter_mut().for_each(|one| one.unnamed = Some(Mutex::default()));
        }
        for (number, one) in after.iter().enumerate() {
            one.routes.iter().for_each(|&route| operations[route].after.push(number));
        }
        (plan, operations, collected, after)
    };
    if let Some(part) = &mut part {
        split_contracts(&world, &plan.start, part)?;
    }
    let start = makers(&world, &plan.start, Some(&plan))?;
    let mut compiled = Vec::with_capacity(operations.len());
    for operation in operations {
        let steps = makers(&world, &operation.needs.steps, None)?;
        compiled.push((Arc::new(operation), steps));
    }
    let hooks = hooks_of_start(&tools, &world, &plan.start)?;
    // With `replace=` or in one service of a split app, a class is not made on purpose.
    let unrun_in = (folder.clone(), flavor.clone(), !replaced_some && part.is_none());
    let step_of = |unit: &Provider| {
        let found = plan
            .start
            .iter()
            .position(|step| step.provider.source == unit.source);
        found.expect("every unit is made at the start")
    };
    let places: Vec<usize> = units.iter().map(|(unit, _)| step_of(unit)).collect();
    let needs = compiled
        .iter()
        .map(|(operation, _)| (operation, places[operation.unit]));
    let reach = needs
        .map(|(operation, unit)| Reach::of(&world, &plan.start, Some(unit), &operation.needs))
        .collect::<PyResult<Vec<_>>>()?;
    // `once=True`: what each such command reaches, for the database module.
    let once = compiled
        .iter()
        .zip(&reach)
        .enumerate()
        .filter(|(_, ((operation, _), _))| operation.once)
        .map(|(number, ((operation, _), reach))| {
            let classes = PyTuple::new(py, reach.classes(py, &world, &plan.start))?;
            Ok((number, operation.name.clone(), classes.unbind()))
        })
        .collect::<PyResult<Vec<_>>>()?;
    // `lock=`: the same, for the check of the one database of each such command.
    let locked = compiled
        .iter()
        .zip(&reach)
        .enumerate()
        .filter(|(_, ((operation, _), _))| operation.lock.is_some())
        .map(|(number, ((operation, _), reach))| {
            let classes = PyTuple::new(py, reach.classes(py, &world, &plan.start))?;
            Ok((number, operation.name.clone(), classes.unbind()))
        })
        .collect::<PyResult<Vec<_>>>()?;
    // After the routes and the work: every rule must be asked by one of them.
    let Collected { works: drafts_of_work, faults: drafts_of_faults } = collected;
    for draft in &drafts_of_work {
        if let Some(allow) = draft.allow() {
            access.work(allow.bind(py))?;
        }
    }
    // In a service, another one may be the one that asks a rule.
    if part.is_none() {
        access.finish()?;
    }
    let (access_object, row_rules) = access.row_rules()?;
    let runnable = |draft: WorkDraft| -> PyResult<Runnable> {
        let method = draft.finish(&plan, |unit| places[unit]);
        let this = match method.this {
            From::App(step) => Some(step as usize),
            _ => None,
        };
        let calls = Reach::of(&world, &plan.start, this, &method.needs)?.contract;
        let makers = makers(&world, &method.needs.steps, None)?;
        Ok(Runnable {
            method: Arc::new(method),
            makers,
            calls,
            sets: None,
            carry: None,
        })
    };
    let works = drafts_of_work.into_iter().map(runnable).collect::<PyResult<Vec<_>>>()?;
    let mut takes = Vec::with_capacity(drafts_of_faults.len());
    let mut faults = Vec::with_capacity(drafts_of_faults.len());
    for (taken, draft) in drafts_of_faults {
        let made = runnable(draft)?;
        // The engine answers without a caller too, so nothing may depend on one.
        if made.method.info.needs_caller {
            let takes_it = made.method.args.iter().any(|one| matches!(one.from, WorkArg::Injected(From::Caller)));
            let needed = made.method.needs.steps.iter().any(|step| {
                let parts = step.arguments.iter().chain(&step.attributes);
                parts.into_iter().any(|(_, from)| *from == From::Caller)
            });
            if takes_it || needed {
                stop!(
                    "{} needs a caller through what it injects. An error can happen without \
                     one: take caller: Caller | None instead.",
                    made.method.info.name
                );
            }
        }
        takes.push(taken);
        faults.push(made);
    }
    // Said on each route: a `check` of its `@db` function may raise what one takes.
    for (operation, _) in &mut compiled {
        let feature = unit_features[operation.unit];
        let scope = takes.iter().filter(|one| one.feature.is_none() || one.feature == feature);
        let caught = scope.flat_map(|one| one.classes.iter().map(|class| class.clone_ref(py))).collect();
        if let Some(operation) = Arc::get_mut(operation) {
            operation.caught = caught;
        }
    }
    // A method that nobody reaches is said, not silently left out.
    let taken: Vec<&str> = faults.iter().map(|one| one.method.info.name.as_str()).collect();
    forgotten(py, &folder, &taken, &|class| {
        let feature = world.features.of(class, &module_of(class));
        part.as_ref().zip(feature).is_some_and(|(part, at)| !part.has(&world.features.list[at as usize].get().name))
    })?;
    let afters = drafts_of_after
        .into_iter()
        .map(|After { draft, public, .. }| {
            let method = draft.finish(&plan, |unit| places[unit]);
            if public && method.info.needs_caller {
                let takes_it = method.args.iter().any(|one| matches!(one.from, WorkArg::Caller));
                let why = if takes_it { "takes caller: Caller" } else { "injects what needs a caller" };
                stop!(
                    "{} {why}, but it hears of a public route, which has none. Take caller: \
                     Caller | None instead.",
                    method.info.name
                );
            }
            let this = match method.this {
                From::App(step) => Some(step as usize),
                _ => None,
            };
            let calls = Reach::of(&world, &plan.start, this, &method.needs)?.contract;
            let makers = makers(&world, &method.needs.steps, None)?;
            Ok(Runnable { method: Arc::new(method), makers, calls, sets: None, carry: None })
        })
        .collect::<PyResult<Vec<Runnable>>>()?;
    let of_units: Vec<_> = units.iter().map(|(_, class)| module_of(class)).collect();
    let taken: Vec<&str> = afters.iter().map(|one| one.method.info.name.as_str()).collect();
    forgotten_after(py, &of_units, &taken)?;
    let drafts_info: Vec<_> = works.iter().map(|one| one.method.info.clone()).collect();
    if looking {
        let classes = circles::classes(world.sources.iter().map(|one| &one.object));
        let methods = works.iter().chain(&faults).map(|one| &*one.method);
        circles::events(&world, &plan.start, methods, &classes, &folder)?;
        circles::objects(&plan.start);
    }
    for ((operation, _), reached) in compiled.iter().zip(&reach) {
        if reached.flags && operation.share {
            stop!("{} reaches a flags provider. Remove share=True.", operation.name);
        }
    }
    let requests = compiled.iter().map(|(one, _)| &one.needs);
    let requests = requests.chain(works.iter().chain(&faults).chain(&afters).map(|one| &one.method.needs));
    let loaded = reach::classes(&world, &units, &plan.start, requests)?;
    if !world.flags {
        for class in &loaded {
            if reach::flags_class(class)? {
                stop!("{} declares feature flags. Add \"flags\" to [modules] use.", type_name(class));
            }
        }
    }
    // Before `finish`: the events of `@state` are events of the app.
    let states = states::read(&mut world, &tools, &plan.start, &loaded)?;
    // Schemas are made only when somebody will read them.
    let listed = modules.as_ref().is_some_and(|plan| plan.asks("engine.events/1"));
    let event_list = match listed {
        true => {
            let works = drafts_info.iter().map(|info| &**info);
            events_list::of(py, &tools, world.flows.types(), works)
        }
        false => Vec::new(),
    };
    let atlas = atlas::wanted().then(|| {
        let name = world.config.app().map(|app| app.name).unwrap_or_default();
        let receivers = modules.as_ref().map(|plan| plan.receivers(&mut world.config));
        let made = atlas::Made {
            world: &world,
            start: &plan.start,
            units: &units,
            operations: &compiled,
            works: &works,
            modules: modules.as_ref(),
            access: access_object.as_ref().filter(|_| row_rules).map(|one| one.bind(py)),
            shape,
            folder: &folder,
            name,
            receivers: receivers.unwrap_or_default(),
        };
        Box::new(atlas::build(&made))
    });
    let flows = world.flows.finish();
    let classes = PyTuple::new(py, loaded)?.unbind();
    let unit_gates: Vec<_> = units
        .iter()
        // Only the units that a feature lists: a plain unit next to a feature in
        // one file must not be refused because the feature is busy.
        .map(|(_, class)| {
            let feature = world.features.listing(class)?;
            let most = world.features.list[feature as usize].get().max_inflight?;
            Some((feature, most))
        })
        .collect();
    let mut config = world.config;
    let app = config.app().map_err(from_core)?;
    let server = config.server().map_err(from_core)?;
    let limits = config.limits(LimitSettings::default()).map_err(from_core)?;
    let shared_rates = SharedRates::read(&mut config, limits.shared_rates)?;
    let security = config.security().map_err(from_core)?;
    let dpop = dpop::asked(&mut config, &security)?;
    let unrouted = match answer {
        Some(class) => {
            tools.names.route.set(Naming::read(json_names, "App")?);
            tools.edge(|| app_wrapper(&tools, class))?
        }
        None => None,
    };
    let wrapped = compiled.iter().filter(|(one, _)| one.answers.as_ref().is_some_and(|said| said.wrapper.is_some()));
    if server.errors == v2_config::ErrorShape::Problem && (unrouted.is_some() || wrapped.count() > 0) {
        stop!(
            "errors = \"problem\" and a wrapper of the answers give two forms to one error. Remove \
             errors from [server], or answer= from App, the features, units and routes."
        );
    }
    let logins = [modules.as_ref().and_then(|plan| plan.auth_cookie()), security.session_cookie.as_deref()];
    refuse_login_cookies(&compiled, logins)?;
    let answered = config.answers().map_err(from_core)?;
    let answers = Arc::new(super::out::Rules {
        folders: answered.folders,
        redirects: answered.redirects,
        session_cookie: security.session_cookie.clone(),
        login_cookie: None,
    });
    // Only a `once=True` route with a Reply seals what it stores.
    let replies = compiled.iter().any(|(one, _)| one.once && one.out.is_some());
    let keys = match replies {
        true => Arc::new(super::once_kept::Keys::read(&mut config).map_err(from_core)?),
        false => Arc::default(),
    };
    let web = Web::read(&mut config, modules.as_ref(), security.session_cookie)?;
    if checking::active() {
        answers_tables(py, &units, compiled.iter().map(|(one, _)| &**one), apart)?;
    }
    // Settings of features of other services are not read here.
    if part.is_none() {
        config.refuse_unused().map_err(from_core)?;
    }
    if v2_config::redact::active() {
        clean_logs(py)?;
    }
    if let Some(plan) = &modules {
        let paths: Vec<_> = compiled
            .iter()
            .map(|(one, _)| (&one.method, one.path.as_str(), one.name.as_str()))
            .collect();
        check_web(plan.web_routes(), &paths, !has_callers)?;
        for route in plan.web_routes() {
            let most = route.session.as_ref().and_then(|session| session.max_message);
            if most.is_some_and(|most| most > limits.max_body_bytes) {
                stop!(
                    "the session {} of {} has max_message over [limits] max_body_bytes. Lower it, or raise the limit.",
                    route.path,
                    route.module
                );
            }
        }
    }
    let stored = modules.as_ref().is_some_and(|plan| plan.gives("storage.open/1"));
    let downloads = compiled.iter().find(|(operation, _)| operation.out.as_ref().is_some_and(|out| out.download));
    if let Some((operation, _)) = downloads
        && !stored
    {
        stop!(
            "{} returns a Download, which needs a storage module. Add one to [modules] use, such as \"local\".",
            operation.name
        );
    }
    let closed = compiled.iter().find(|(operation, _)| !operation.public);
    if let Some((closed, _)) = closed
        && !has_callers
    {
        stop!(
            "{} needs a known caller, but the app has no tokens and no module that says who calls. \
                 Pass tokens in dev, use such a module, or set public=True on it.",
            closed.name
        );
    }
    if let Some(part) = &mut part {
        part.events = flows.is_some();
        // A stored event stays in the database of its service. Only a broker
        // brings it to another one.
        let (sends, reads) = flows.as_ref().map_or((false, false), |flows| flows.stored());
        let listens = works.iter().any(|one| one.method.info.module == "events");
        let missing = match (&modules, sends || reads || listens) {
            (Some(plan), true) => plan.broker_missing(&mut config, sends, reads || listens),
            _ => None,
        };
        if let Some(missing) = missing {
            stop!(
                "stored events (@event(durable=True)) of a split app go through a broker: add {missing}. \
                 See the page of brokers"
            );
        }
    }
    let roles = access.table().map(Arc::new);
    let stored = access.stored_code().map(Arc::new);
    Ok(App {
        answer: unrouted,
        part: part.map(Arc::new),
        access: access_object,
        row_rules,
        roles,
        stored,
        config: Mutex::new(config),
        name: app.name,
        flavor,
        server,
        limits,
        shared_rates,
        headers: security.headers,
        fresh: security.fresh,
        dpop,
        web,
        answers,
        keys,
        tokens,
        start,
        classes,
        units: places,
        hooks,
        unrun_in,
        operations: compiled,
        modules,
        shape,
        unit_gates,
        reach,
        once,
        locked,
        works,
        afters,
        takes,
        faults,
        unit_features,
        atlas,
        event_list,
        flows,
        states,
    })
}

fn listed<'py>(sources: Option<&Bound<'py, PyAny>>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let Some(sources) = sources else {
        return Ok(Vec::new());
    };
    sources.try_iter()?.collect()
}

fn described<'py>(
    world: &mut PyWorld<'_, 'py>,
    sources: &[Bound<'py, PyAny>],
) -> PyResult<Vec<Provider>> {
    sources
        .iter()
        .map(|source| world.describe(source))
        .collect()
}

/// Notes which contracts this service gives and asks, and who may call them.
fn split_contracts(world: &PyWorld<'_, '_>, start: &[Step], part: &mut Part) -> PyResult<()> {
    let name_of = |at: u32| world.features.list[at as usize].get().name.clone();
    for given in world.contracts.values() {
        let Some(feature) = given.giver.feature.map(name_of) else {
            continue;
        };
        let spec = given.spec.clone();
        let asked = start.iter().any(|step| {
            step.provider.kind == Kind::Contract
                && world.contract_spec(step.provider.source).name == spec.name
        });
        if given.remote.is_some() {
            if !asked {
                continue;
            }
            let mine = world.features.list.iter().map(|one| one.get());
            let named = mine.filter(|one| part.has(&one.name)).any(|one| one.needs.contains(&feature));
            if !named {
                stop!(
                    "{} is given by the feature {feature} of another service. Name it in the \
                     feature that asks: needs=(\"{feature}\",)",
                    spec.name
                );
            }
            part.asked.push(spec);
            continue;
        }
        let found = start.iter().position(|step| {
            let source = world.sources.get(step.provider.source as usize);
            // All of a kind (`list[T]`) has no source, so it gives no contract.
            step.provider.kind != Kind::Contract
                && source.is_some_and(|source| source.object.is(&given.giver.class))
        });
        let Some(step) = found else {
            continue;
        };
        part.allow(&world.features, &feature, &spec.name);
        part.served.push((spec, step, reach::reached(world, start, step)));
    }
    let names = part.served.iter().map(|one| &one.0.name).chain(part.asked.iter().map(|one| &one.name));
    let mut seen = HashSet::new();
    if let Some(twice) = names.into_iter().find(|name| !seen.insert(*name)) {
        stop!("two contracts are named {twice}. Services find a contract by its name: rename one");
    }
    Ok(())
}

/// Every module that a feature needs is in `[modules] use`. A feature may also
/// name a feature whose contract it asks, which a split app requires.
fn check_needs(features: &Features<'_>, config: &mut Config, part: Option<&Part>) -> PyResult<()> {
    let used = config.module_names().map_err(from_core)?;
    for feature in &features.list {
        let feature = feature.get();
        if part.is_some_and(|part| !part.has(&feature.name)) {
            continue;
        }
        let other = |need: &String| features.list.iter().any(|one| one.get().name == *need);
        if let Some(need) = feature.needs.iter().find(|need| !used.contains(need) && !other(need)) {
            stop!(
                "the feature {} needs the module {need}, which is not in use. Run: vector2 \
                 install {need}",
                feature.name
            );
        }
    }
    Ok(())
}

/// Logs and tracebacks from now on pass through `redact`.
fn clean_logs(py: Python<'_>) -> PyResult<()> {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Relaxed) {
        return Ok(());
    }
    py.import("vector2._logs")?
        .call_method0("install")
        .map(drop)
}

fn read_tokens(
    tokens: Option<&Bound<'_, PyDict>>,
    flavor: &str,
) -> PyResult<Vec<(String, Caller)>> {
    let mut known = Vec::new();
    for (token, caller) in tokens.into_iter().flatten() {
        known.push((token.extract()?, caller.cast::<Caller>()?.get().clone()));
    }
    if !known.is_empty() && flavor != "dev" {
        stop!("Remove the fixed tokens. They are for dev only.");
    }
    Ok(known)
}

/// The folder of the file that creates the app, wherever that is run from.
fn folder_of_caller(py: Python<'_>) -> PyResult<PathBuf> {
    let file = caller_globals(py)?.get_item("__file__")?;
    let file: Option<PathBuf> = file.map(|file| file.extract()).transpose()?.flatten();
    let folder = file
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    Ok(folder.unwrap_or_default())
}

/// A handler that read the cookie of the login could give it away, or believe it
/// without the checks of the engine. Asked here, so `vector2 check` says it too.
fn refuse_login_cookies(compiled: &[(Arc<Operation>, Arc<[Maker]>)], logins: [Option<&str>; 2]) -> PyResult<()> {
    for (operation, _) in compiled {
        for param in &operation.query_params {
            if matches!(param.origin(), Origin::Cookie) && logins.contains(&Some(param.name())) {
                stop!(
                    "{}: the cookie {} holds the login of the app, which the engine checks itself. Take \
                     `caller: Caller`, or give the cookie another name.",
                    operation.name,
                    param.name()
                );
            }
        }
    }
    Ok(())
}
