//! The contracts of a split app.

use std::collections::HashSet;

use pyo3::prelude::*;
use v2_inject::{Kind, Step};

use crate::declare::PyWorld;
use crate::errors::stop;
use super::super::reach;
use super::super::remote::{Offered, Part};

/// Notes which contracts this service gives and asks, and who may call them.
pub(super) fn split_contracts(world: &PyWorld<'_, '_>, start: &[Step], part: &mut Part) -> PyResult<()> {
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
        part.served.push(Offered { spec, step, reached: reach::reached(world, start, step), late: Default::default() });
    }
    let names = part.served.iter().map(|one| &one.spec.name).chain(part.asked.iter().map(|one| &one.name));
    let mut seen = HashSet::new();
    if let Some(twice) = names.into_iter().find(|name| !seen.insert(*name)) {
        stop!("two contracts are named {twice}. Services find a contract by its name: rename one");
    }
    Ok(())
}
