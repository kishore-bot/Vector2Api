//! What the app lists beside its units, who gives each contract, and which of
//! it this service makes.

use pyo3::prelude::*;

use crate::declare::{Access, Chain, Contracts, Features, Tools, find_givers, module_of};
use super::listed;
use super::super::checks::{feature_chains, refuse_hooked_contracts};
use super::super::modules;
use super::super::remote::Part;

pub(super) struct Listed<'py> {
    pub(super) provide: Vec<Bound<'py, PyAny>>,
    pub(super) replace: Vec<Bound<'py, PyAny>>,
    pub(super) replaced_some: bool,
    /// `guards=` and `around=` of the app, and of each feature.
    pub(super) everywhere: Chain<'py>,
    pub(super) by_feature: Vec<Chain<'py>>,
    pub(super) access: Access<'py>,
    pub(super) contracts: Contracts<'py>,
    pub(super) replaced: Vec<Bound<'py, PyAny>>,
}

/// The keywords of `App` that name classes.
pub(super) struct Keywords<'a, 'py> {
    pub(super) provide: Option<&'a Bound<'py, PyAny>>,
    pub(super) replace: Option<&'a Bound<'py, PyAny>>,
    pub(super) guards: Option<&'a Bound<'py, PyAny>>,
    pub(super) around: Option<&'a Bound<'py, PyAny>>,
}

/// Takes out of `units` and `services` what another service of a split app has.
pub(super) fn listing<'py>(
    tools: &Tools<'py>,
    keywords: &Keywords<'_, 'py>,
    modules: Option<&modules::Plan>,
    flavor: &str,
    features: &Features<'py>,
    part: Option<&Part>,
    (units, services): (&mut Vec<Bound<'py, PyAny>>, &mut Vec<Bound<'py, PyAny>>),
) -> PyResult<Listed<'py>> {
    let Keywords { provide, replace, guards, around } = *keywords;
    let installed = |name: &str| modules.as_ref().is_some_and(|plan| plan.uses(name));
    let (mut provide, mut replace) = (listed(provide)?, listed(replace)?);
    let replaced_some = !replace.is_empty();
    let everywhere = Chain::read(tools, "App", guards, around)?;
    let by_feature = feature_chains(tools, features)?;
    let access = Access::read(tools, &provide, &replace, units, installed("roles"))?;
    let (contracts, replaced) = find_givers(
        tools,
        features,
        flavor,
        services,
        units,
        &mut provide,
        &mut replace,
    )?;
    refuse_hooked_contracts(&contracts, features, &by_feature)?;
    // A service makes the units and services of its own features, and of none else.
    let mut contracts = contracts;
    if let Some(part) = part {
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
    Ok(Listed { provide, replace, replaced_some, everywhere, by_feature, access, contracts, replaced })
}
