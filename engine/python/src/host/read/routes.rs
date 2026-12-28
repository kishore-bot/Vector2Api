//! What each route runs: its steps, its unit and what it reaches.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_inject::{Plan, Provider};

use crate::declare::{Hook, Operation, PyWorld, Tools, hooks_of_start};
use super::super::make::{Maker, makers};
use super::super::reach::Reach;

pub(super) struct Routes {
    pub(super) start: Arc<[Maker]>,
    pub(super) compiled: Vec<(Arc<Operation>, Arc<[Maker]>)>,
    pub(super) hooks: Vec<Hook>,
    pub(super) unrun_in: (PathBuf, String, bool),
    /// The step of the start that makes each unit.
    pub(super) places: Vec<usize>,
    pub(super) reach: Vec<Reach>,
    pub(super) once: Vec<(usize, String, Py<PyTuple>)>,
    pub(super) locked: Vec<(usize, String, Py<PyTuple>)>,
}

/// `replaced_some` and `alone` (no other service) say which marks may never run.
pub(super) fn routes<'py>(
    tools: &Tools<'py>,
    world: &PyWorld<'_, 'py>,
    plan: &Plan,
    operations: Vec<Operation>,
    units: &[(Provider, Bound<'py, PyAny>)],
    (folder, flavor): (&Path, &str),
    (replaced_some, alone): (bool, bool),
) -> PyResult<Routes> {
    let py = tools.py;
    let start = makers(world, &plan.start, Some(plan))?;
    let mut compiled = Vec::with_capacity(operations.len());
    for operation in operations {
        let steps = makers(world, &operation.needs.steps, None)?;
        compiled.push((Arc::new(operation), steps));
    }
    let hooks = hooks_of_start(tools, world, &plan.start)?;
    // With `replace=` or in one service of a split app, a class is not made on purpose.
    let unrun_in = (folder.to_path_buf(), flavor.to_owned(), !replaced_some && alone);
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
        .map(|(operation, unit)| Reach::of(world, &plan.start, Some(unit), &operation.needs))
        .collect::<PyResult<Vec<_>>>()?;
    // `once=True`: what each such command reaches, for the database module.
    let once = compiled
        .iter()
        .zip(&reach)
        .enumerate()
        .filter(|(_, ((operation, _), _))| operation.once)
        .map(|(number, ((operation, _), reach))| {
            let classes = PyTuple::new(py, reach.classes(py, world, &plan.start))?;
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
            let classes = PyTuple::new(py, reach.classes(py, world, &plan.start))?;
            Ok((number, operation.name.clone(), classes.unbind()))
        })
        .collect::<PyResult<Vec<_>>>()?;
    Ok(Routes { start, compiled, hooks, unrun_in, places, reach, once, locked })
}
