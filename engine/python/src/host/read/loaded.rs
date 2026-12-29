//! What is known once every method is read: the classes, the states, the
//! events, the gates and what `vector2 explain` answers.

use std::path::Path;
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_config::Shape;
use v2_inject::{Plan, Provider};

use crate::circles;
use crate::declare::{Operation, PyWorld, StateMethod, Tools, type_name};
use crate::errors::stop;
use crate::flows::Events;
use super::work::Work;
use super::super::atlas;
use super::super::events_list::{self, EventInfo};
use super::super::make::Maker;
use super::super::modules;
use super::super::reach::{self, Reach};
use super::super::states;
use super::super::work::Runnable;

pub(super) struct Loaded {
    pub(super) classes: Py<PyTuple>,
    pub(super) states: Vec<(usize, Vec<Arc<StateMethod>>)>,
    pub(super) event_list: Vec<EventInfo>,
    pub(super) atlas: Option<Box<v2_studio_format::Explain>>,
    pub(super) flows: Option<Arc<Events>>,
    pub(super) unit_gates: Vec<Option<(u32, usize)>>,
}

/// Everything that was compiled.
pub(super) struct Compiled<'a, 'py> {
    pub(super) plan: &'a Plan,
    pub(super) units: &'a [(Provider, Bound<'py, PyAny>)],
    pub(super) operations: &'a [(Arc<Operation>, Arc<[Maker]>)],
    pub(super) reach: &'a [Reach],
    pub(super) work: &'a Work,
    pub(super) afters: &'a [Runnable],
}

pub(super) fn loaded<'py>(
    tools: &Tools<'py>,
    world: &mut PyWorld<'_, 'py>,
    made: &Compiled<'_, 'py>,
    modules: Option<&modules::Plan>,
    (shape, folder, looking): (Shape, &Path, bool),
) -> PyResult<Loaded> {
    let py = tools.py;
    let Compiled { plan, units, operations: compiled, reach, work, afters } = *made;
    let Work { works, faults, access_object, row_rules, .. } = work;
    let row_rules = *row_rules;
    let drafts_info: Vec<_> = works.iter().map(|one| one.method.info.clone()).collect();
    if looking {
        let classes = circles::classes(world.sources.iter().map(|one| &one.object));
        let methods = works.iter().chain(faults).map(|one| &*one.method);
        circles::events(world, &plan.start, methods, &classes, folder)?;
        circles::objects(&plan.start);
    }
    for ((operation, _), reached) in compiled.iter().zip(reach) {
        if reached.flags && operation.share {
            stop!("{} reaches a flags provider. Remove share=True.", operation.name);
        }
    }
    let requests = compiled.iter().map(|(one, _)| &one.needs);
    let requests = requests.chain(works.iter().chain(faults).chain(afters).map(|one| &one.method.needs));
    let loaded = reach::classes(world, units, &plan.start, requests)?;
    if !world.flags {
        for class in &loaded {
            if reach::flags_class(class)? {
                stop!("{} declares feature flags. Add \"flags\" to [modules] use.", type_name(class));
            }
        }
    }
    // Before `finish`: the events of `@state` are events of the app.
    let states = states::read(world, tools, &plan.start, &loaded)?;
    // Schemas are made only when somebody will read them.
    let listed = modules.is_some_and(|plan| plan.asks("engine.events/1"));
    let event_list = match listed {
        true => {
            let works = drafts_info.iter().map(|info| &**info);
            events_list::of(py, tools, world.flows.types(), works)
        }
        false => Vec::new(),
    };
    let atlas = atlas::wanted().then(|| {
        let name = world.config.app().map(|app| app.name).unwrap_or_default();
        let receivers = modules.map(|plan| plan.receivers(&mut world.config));
        let made = atlas::Made {
            world,
            start: &plan.start,
            units,
            operations: compiled,
            works,
            modules,
            access: access_object.as_ref().filter(|_| row_rules).map(|one| one.bind(py)),
            shape,
            folder,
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
    Ok(Loaded { classes, states, event_list, atlas, flows, unit_gates })
}
