//! Builds the graph: the operations of the routes, the work of the modules and
//! the plan of what is made.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use pyo3::prelude::*;
use v2_config::Shape;
use v2_inject::{Graph, Plan, Provider};

use crate::circles;
use crate::declare::{
    Access, After, Chain, Collected, Operation, PyWorld, Tools, collect_after, collect_work, compile,
};
use crate::errors::from_core;
use super::contracts::split_contracts;
use super::super::atlas;
use super::super::modules;
use super::super::remote::Part;

/// What the app says about how its graph is built.
pub(super) struct Wiring<'a, 'py> {
    pub(super) flavor: &'a str,
    pub(super) shape: Shape,
    pub(super) modules: Option<&'a modules::Plan>,
    pub(super) access: &'a Access<'py>,
    pub(super) direct: &'a HashSet<usize>,
    pub(super) folder: &'a Path,
}

/// What goes into the graph.
pub(super) struct Inputs<'a, 'py> {
    pub(super) providers: Vec<Provider>,
    pub(super) provide: Vec<Provider>,
    pub(super) replace: Vec<Provider>,
    pub(super) units: &'a [(Provider, Bound<'py, PyAny>)],
    pub(super) outer: &'a [Chain<'py>],
    pub(super) wrappers: &'a [Option<Bound<'py, PyAny>>],
    pub(super) names_of: &'a [Option<String>],
}

pub(super) struct Planned {
    pub(super) plan: Plan,
    pub(super) operations: Vec<Operation>,
    pub(super) collected: Collected,
    pub(super) afters: Vec<After>,
}

pub(super) fn plan<'py>(
    tools: &Tools<'py>,
    wiring: &Wiring<'_, 'py>,
    world: &mut PyWorld<'_, 'py>,
    inputs: Inputs<'_, 'py>,
    part: Option<&mut Part>,
) -> PyResult<Planned> {
    let Wiring { flavor, shape, modules, access, direct, folder } = *wiring;
    let Inputs { providers, provide, replace, units, outer, wrappers, names_of } = inputs;
    let installed = |name: &str| modules.is_some_and(|plan| plan.uses(name));
    let (plan, operations, collected, drafts_of_after) = {
        let mut graph = match Graph::new(world, flavor, providers, provide, replace) {
            Ok(graph) => graph,
            Err(error) => return Err(world.failed.take().unwrap_or_else(|| from_core(error))),
        };
        if shape == Shape::Monolith {
            graph.allow_direct();
        }
        // Docstrings and answer types: for modules, and for `explain`.
        let describe = modules.is_some() || atlas::wanted();
        let drafts = compile(tools, &mut graph, units, describe, access, outer, wrappers, names_of)?;
        let collected = collect_work(tools, &mut graph, units, &installed, direct)?;
        let after = collect_after(tools, &mut graph, units, &drafts)?;
        let plan = match graph.finish() {
            Ok(plan) => plan,
            Err(error) => {
                let classes = circles::classes(world.sources.iter().map(|one| &one.object));
                circles::refuse(std::mem::take(&mut world.circles), &classes, folder)?;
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
    if let Some(part) = part {
        split_contracts(world, &plan.start, part)?;
    }
    Ok(Planned { plan, operations, collected, afters: drafts_of_after })
}
