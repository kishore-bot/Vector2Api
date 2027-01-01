//! The world of the graph: the units, what is made beside them, and what each
//! unit takes from its app and its feature.

use pyo3::prelude::*;
use v2_config::Config;
use v2_inject::Provider;

use crate::errors::stop;
use crate::declare::{Chain, Features, Naming, PyWorld, Tools, UNIT, UnitMark, own, type_name};
use super::described;
use super::givers::Listed;
use super::super::modules;

pub(super) struct Described<'t, 'py> {
    pub(super) world: PyWorld<'t, 'py>,
    pub(super) providers: Vec<Provider>,
    pub(super) provide: Vec<Provider>,
    pub(super) replace: Vec<Provider>,
    /// The guards and arounds of the app and of the feature of each unit.
    pub(super) outer: Vec<Chain<'py>>,
    pub(super) wrappers: Vec<Option<Bound<'py, PyAny>>>,
    pub(super) names_of: Vec<Option<String>>,
    pub(super) units: Vec<(Provider, Bound<'py, PyAny>)>,
}

/// What the app says for all of its units.
pub(super) struct Said<'a, 'py> {
    pub(super) flavor: &'a str,
    pub(super) answer: Option<&'a Bound<'py, PyAny>>,
    pub(super) json_names: Option<&'a str>,
}

pub(super) fn describe<'t, 'py>(
    tools: &'t Tools<'py>,
    listed: &mut Listed<'py>,
    said: &Said<'_, 'py>,
    config: Config,
    modules: Option<&modules::Plan>,
    features: Features<'py>,
    (units, services): (Vec<Bound<'py, PyAny>>, &[Bound<'py, PyAny>]),
) -> PyResult<Described<'t, 'py>> {
    let py = tools.py;
    let Said { flavor, answer, json_names } = *said;
    let installed = |name: &str| modules.is_some_and(|plan| plan.uses(name));
    let provided = modules.map(|plan| plan.provided().to_vec());
    let provided = provided.unwrap_or_default();
    let mut world = PyWorld::new(tools, config, provided, features);
    world.contracts = std::mem::take(&mut listed.contracts);
    world.flows.stored = installed("events");
    world.flags = installed("flags");
    let providers = units.iter().map(|unit| world.describe(unit));
    let providers = providers.collect::<PyResult<Vec<_>>>()?;
    let (mut provide, replace) = (
        described(&mut world, &listed.provide)?,
        described(&mut world, &listed.replace)?,
    );
    // The services that features list are part of the app, asked for or not.
    for service in services {
        if listed.replaced.iter().any(|class| class.is(service)) {
            continue;
        }
        let service = world.describe(service)?;
        let flavors = service.flavors.as_ref();
        let used = flavors.is_none_or(|names| names.iter().any(|name| name == flavor));
        if used && !provide.iter().any(|other| other.source == service.source) {
            provide.push(service);
        }
    }
    // A rule is made like a service: its attributes are injected.
    for rule in listed.access.rules() {
        let rule = world.describe(&rule.class)?;
        if !provide.iter().any(|other| other.source == rule.source) {
            provide.push(rule);
        }
    }
    // The chain of the app and of the feature of each unit; the unit adds its own.
    let outer: Vec<_> = providers
        .iter()
        .map(|unit| match unit.feature {
            Some(feature) => listed.everywhere.then(&listed.by_feature[feature as usize]),
            None => listed.everywhere.clone(),
        })
        .collect();
    // A guard and an around are made like a service: their attributes are injected.
    let mut hooked = listed.everywhere.clone();
    for chain in &listed.by_feature {
        hooked = hooked.then(chain);
    }
    for unit in &units {
        let name = type_name(unit);
        let Some(mark) = own(unit, UNIT)? else {
            stop!(
                "{name} stands where the app names its units, but it is no unit. Write @unit above the class, or \
                 name a service or another value in provide=[...]."
            );
        };
        let mark: UnitMark<'py> = mark.extract()?;
        let chain = Chain::read(tools, &name, Some(&mark.guards), Some(&mark.around))?;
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
    Ok(Described { world, providers, provide, replace, outer, wrappers, names_of, units })
}
