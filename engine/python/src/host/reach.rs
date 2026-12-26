//! What a handler reaches in the graph, and which classes a module prepares at
//! the start. Worked out once; no request asks.

use std::collections::HashSet;
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_inject::{From, Kind, Provider, Request, Step};

use super::direct;
use super::make::{Made, Maker};
use crate::declare::{Operation, PyWorld};

/// What one operation reaches: its unit, its parameters, and all they need.
pub(super) struct Reach {
    /// Steps of the start. Their values say their classes.
    made: Vec<usize>,
    /// The classes of what each request makes.
    classes: Vec<Py<PyAny>>,
}

impl Reach {
    pub fn of(
        world: &PyWorld<'_, '_>,
        start: &[Step],
        unit: usize,
        needs: &Request,
    ) -> PyResult<Self> {
        let app = |from: &From| match from {
            From::App(step) => Some(*step as usize),
            _ => None,
        };
        let parts = |step: &Step| {
            let parts = step.arguments.iter().chain(&step.attributes);
            parts.filter_map(|(_, from)| app(from)).collect::<Vec<_>>()
        };
        let mut next = vec![unit];
        next.extend(needs.values.iter().filter_map(app));
        next.extend(needs.steps.iter().flat_map(&parts));
        let mut seen = HashSet::new();
        let mut made = Vec::new();
        while let Some(step) = next.pop() {
            if seen.insert(step) {
                made.push(step);
                next.extend(parts(&start[step]));
            }
        }
        let classes = needs
            .steps
            .iter()
            .filter_map(|step| class_of(world, &step.provider).map(Bound::unbind));
        Ok(Self {
            made,
            classes: classes.collect(),
        })
    }

    /// Whether one of them has a method that calls a module. `known` keeps the
    /// answer for each value of the start.
    pub fn calls_modules(
        &self,
        py: Python<'_>,
        values: &Made,
        known: &mut [Option<bool>],
    ) -> PyResult<bool> {
        for &step in &self.made {
            let calls = match known[step] {
                Some(calls) => calls,
                None => {
                    let class = values[step].bind(py).get_type();
                    let calls = direct::calls_modules(class.as_any())?;
                    known[step] = Some(calls);
                    calls
                }
            };
            if calls {
                return Ok(true);
            }
        }
        for class in &self.classes {
            if direct::calls_modules(class.bind(py))? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The class whose methods the value of a provider has. A function is known by
/// what it says it gives.
fn class_of<'py>(world: &PyWorld<'_, 'py>, provider: &Provider) -> Option<Bound<'py, PyAny>> {
    let source = || world.sources[provider.source as usize].object.clone();
    match provider.kind {
        Kind::Unit | Kind::Class => Some(source()),
        Kind::Function => Some(world.types[provider.gives as usize].clone()),
        Kind::Object => Some(source().get_type().into_any()),
        Kind::Settings | Kind::Caller | Kind::List | Kind::Module => None,
    }
}

/// Every class that joined the app and may have `@db` functions, each once, the
/// units first.
pub(super) fn classes<'py>(
    world: &PyWorld<'_, 'py>,
    units: &[(Provider, Bound<'py, PyAny>)],
    start: &[Step],
    operations: &[(Arc<Operation>, Arc<[Maker]>)],
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let requests = operations.iter().flat_map(|(one, _)| &one.needs.steps);
    let others = start.iter().chain(requests);
    let others = others.filter_map(|step| class_of(world, &step.provider));
    let units = units.iter().map(|(_, class)| class.clone());
    let mut seen = HashSet::new();
    let found = units.chain(others);
    Ok(found
        .filter(|class| class.is_instance_of::<PyType>() && seen.insert(class.as_ptr() as usize))
        .collect())
}
