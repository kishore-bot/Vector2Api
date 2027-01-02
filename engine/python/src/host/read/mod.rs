//! Reads the application: its features, its wiring, its routes and its
//! settings. A wrong one is refused with a message that says what to change.

mod build;
mod contracts;
mod givers;
mod graph;
mod layout;
mod loaded;
mod mcp;
mod refuse;
mod routes;
mod session_cookies;
mod settings;
mod setup;
mod work;
mod world;

use std::sync::{Arc, Mutex};

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};
use v2_inject::Provider;

use crate::declare::{PyWorld, Tools, check_error_classes, load_app};
use super::app::App;
use super::late::LatePlan;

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
    // First: what is read below looks at the modules of the app.
    load_app(py)?;
    let mut setup = setup::setup(py, config, tokens)?;
    let layout = layout::layout(arguments, provide, &mut setup)?;

    // An error class that would answer wrongly is refused before anything runs.
    check_error_classes(py)?;
    let tools = Tools::new(py)?;
    let setup::Setup { flavor, config, modules, tokens, has_callers } = setup;
    let layout::Layout { features, mut units, mut services, direct, shape, mut part, apart, folder, looking } = layout;
    let keywords = givers::Keywords { provide, replace, guards, around };
    let mut listed = givers::listing(
        &tools,
        &keywords,
        modules.as_ref(),
        &flavor,
        &features,
        part.as_ref(),
        (&mut units, &mut services),
    )?;
    let said = world::Said { flavor: &flavor, answer, json_names };
    let described =
        world::describe(&tools, &mut listed, &said, config, modules.as_ref(), features, (units, &services))?;
    let access = listed.access;
    let wiring = graph::Wiring {
        flavor: &flavor,
        shape,
        modules: modules.as_ref(),
        access: &access,
        direct: &direct,
        folder: &folder,
    };
    let built = build::build(&tools, &wiring, described, listed.replaced_some, part.as_mut())?;
    let build::Built { mut world, plan, units, unit_features, routes, mut work, mut afters } = built;
    let routes::Routes { start, compiled, hooks, unrun_in, places, mut reach, once, locked } = routes;
    let late = LatePlan::of(&world, &plan.start, &hooks, &compiled);
    let runs = [&mut work.works[..], &mut work.faults[..], &mut afters[..]];
    late.tell(&plan.start, (&compiled, &places), &mut reach, runs, part.as_mut());
    let all = loaded::Compiled {
        plan: &plan,
        units: &units,
        operations: &compiled,
        reach: &reach,
        work: &work,
        afters: &afters,
    };
    let loaded = loaded::loaded(&tools, &mut world, &all, modules.as_ref(), (shape, &folder, looking))?;
    let loaded::Loaded { classes, states, event_list, atlas, flows, unit_gates } = loaded;
    let of_app = settings::App {
        units: &units,
        compiled: &compiled,
        modules: modules.as_ref(),
        answer,
        json_names,
        apart,
        alone: part.is_none(),
    };
    let mut settings = settings::settings(&tools, &of_app, world.config)?;
    let of_app = refuse::App {
        modules: modules.as_ref(),
        compiled: &compiled,
        works: &work.works,
        flows: flows.as_ref(),
        limits: &settings.limits,
        has_callers,
    };
    refuse::refuse(&of_app, part.as_mut(), &mut settings.config)?;
    let work::Work { works, takes, faults, access_object, row_rules } = work;
    let roles = access.table().map(Arc::new);
    let stored = access.stored_code().map(Arc::new);
    Ok(App {
        answer: settings.unrouted,
        part: part.map(Arc::new),
        access: access_object,
        row_rules,
        roles,
        stored,
        config: Mutex::new(settings.config),
        name: settings.name,
        flavor,
        server: settings.server,
        limits: settings.limits,
        late,
        pools: settings.pools,
        shared_rates: settings.shared_rates,
        headers: settings.headers,
        fresh: settings.fresh,
        dpop: settings.dpop,
        web: settings.web,
        answers: settings.answers,
        keys: settings.keys,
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
