//! What a handler reaches in the graph, and which classes a module prepares at
//! the start. Worked out once; no request asks.

use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_inject::{From, Kind, Provider, Request, Step};

use super::direct;
use super::late::Reached;
use super::make::Made;
use crate::declare::PyWorld;

/// What one operation reaches: its unit, its parameters, and all they need.
pub(super) struct Reach {
    /// Steps of the start. Their values say their classes.
    made: Vec<usize>,
    /// The classes of what each request makes.
    classes: Vec<Py<PyAny>>,
    /// A contract is among them.
    pub contract: bool,
    /// A flag provider needs the verified asker even in a synchronous handler.
    pub flags: bool,
    /// The lazy objects among them, also behind contracts. Set by `LatePlan`.
    pub late: Reached,
}

impl Reach {
    pub fn of(
        world: &PyWorld<'_, '_>,
        start: &[Step],
        // The step of the object that has the method, when the start made it.
        unit: Option<usize>,
        needs: &Request,
    ) -> PyResult<Self> {
        let mut next: Vec<usize> = unit.into_iter().collect();
        next.extend(needs.values.iter().filter_map(of_start));
        next.extend(needs.steps.iter().flat_map(parts));
        let (made, contract) = walk(start, next.clone(), false);
        let classes = needs
            .steps
            .iter()
            .filter_map(|step| class_of(world, &step.provider).map(Bound::unbind));
        let classes: Vec<_> = classes.collect();
        let flags = if world.flags {
            let (reachable, _) = walk(start, next, true);
            let app = reachable.iter().filter_map(|&step| class_of(world, &start[step].provider));
            let request = classes.iter().map(|class| class.bind(world.tools.py).clone());
            let mut found = false;
            for class in app.chain(request) {
                if flags_class(&class)? {
                    found = true;
                    break;
                }
            }
            found
        } else {
            false
        };
        Ok(Self { made, contract, classes, flags, late: Reached::default() })
    }

    /// Every class that the operation reaches: the unit, its parts and what is
    /// made for each request. The database of `once=True` is found in them.
    pub fn classes<'py>(
        &self,
        py: Python<'py>,
        world: &PyWorld<'_, 'py>,
        start: &[Step],
    ) -> Vec<Bound<'py, PyAny>> {
        let made = self.made.iter().filter_map(|&step| class_of(world, &start[step].provider));
        let request = self.classes.iter().map(|class| class.bind(py).clone());
        // A function may give what is no class; it has no `@db` methods.
        made.chain(request).filter(|class| class.is_instance_of::<PyType>()).collect()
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

fn of_start(from: &From) -> Option<usize> {
    match from {
        From::App(step) => Some(*step as usize),
        _ => None,
    }
}

/// The steps of the start that a step takes its parts from.
fn parts(step: &Step) -> impl Iterator<Item = usize> {
    let parts = step.arguments.iter().chain(&step.attributes);
    parts.filter_map(|(_, from)| of_start(from))
}

/// All steps that these need, and whether a contract is among them. It does not
/// go past a contract: the service behind it has a scope of its own.
fn walk(start: &[Step], mut next: Vec<usize>, enter_contracts: bool) -> (Vec<usize>, bool) {
    let mut seen = HashSet::new();
    let (mut made, mut contract) = (Vec::new(), false);
    while let Some(step) = next.pop() {
        if !seen.insert(step) {
            continue;
        }
        if start[step].provider.kind == Kind::Contract {
            contract = true;
            if !enter_contracts {
                continue;
            }
        }
        made.push(step);
        next.extend(parts(&start[step]));
    }
    (made, contract)
}

/// The classes that the service behind a contract reaches.
pub(super) fn behind(world: &PyWorld<'_, '_>, start: &[Step], contract: usize) -> Vec<Py<PyAny>> {
    let (made, _) = walk(start, parts(&start[contract]).collect(), false);
    let classes = made
        .iter()
        .filter_map(|&step| class_of(world, &start[step].provider));
    classes.map(Bound::unbind).collect()
}

/// The classes that the service made at `step` of the start reaches.
pub(super) fn reached(world: &PyWorld<'_, '_>, start: &[Step], step: usize) -> Vec<Py<PyAny>> {
    let (made, _) = walk(start, vec![step], false);
    let classes = made
        .iter()
        .filter_map(|&step| class_of(world, &start[step].provider));
    classes.map(Bound::unbind).collect()
}

/// The class whose methods the value of a provider has. A function is known by
/// what it says it gives.
pub(super) fn class_of<'py>(world: &PyWorld<'_, 'py>, provider: &Provider) -> Option<Bound<'py, PyAny>> {
    let source = || world.sources[provider.source as usize].object.clone();
    match provider.kind {
        Kind::Unit | Kind::Class => Some(source()),
        Kind::Function => Some(world.types[provider.gives as usize].clone()),
        Kind::Object => Some(source().get_type().into_any()),
        Kind::Settings | Kind::Caller | Kind::List | Kind::Module | Kind::Contract => None,
    }
}

pub(super) fn flags_class(class: &Bound<'_, PyAny>) -> PyResult<bool> {
    if !class.is_instance_of::<PyType>() {
        return Ok(false);
    }
    Ok(crate::declare::own(class, "__vector_flags__")?.is_some())
}

/// Every class that joined the app and may have `@db` functions, each once, the
/// units first.
pub(super) fn classes<'a, 'py>(
    world: &PyWorld<'_, 'py>,
    units: &[(Provider, Bound<'py, PyAny>)],
    start: &[Step],
    // What handlers and runs of work make for themselves.
    requests: impl Iterator<Item = &'a Request>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let requests = requests.flat_map(|needs| &needs.steps);
    let others = start.iter().chain(requests);
    let others = others.filter_map(|step| class_of(world, &step.provider));
    let units = units.iter().map(|(_, class)| class.clone());
    let mut seen = HashSet::new();
    let found = units.chain(others);
    Ok(found
        .filter(|class| class.is_instance_of::<PyType>() && seen.insert(class.as_ptr() as usize))
        .collect())
}
