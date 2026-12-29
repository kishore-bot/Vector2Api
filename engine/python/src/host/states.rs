//! `@state`: read with the app, and put on its objects when a server is made.

use std::sync::Arc;

use pyo3::prelude::*;
use v2_inject::Step;

use super::app::App;
use super::make::Made;
use super::reach::class_of;
use crate::declare::{PyWorld, StateMethod, Tools, states_of, type_name};
use crate::errors::stop;
use crate::flows::{BoundState, States};

/// The `@state` methods of the app, by the step that makes their object.
pub(super) fn read<'py>(
    world: &mut PyWorld<'_, 'py>,
    tools: &Tools<'py>,
    start: &[Step],
    // Every class of the app, also those that each request makes.
    loaded: &[Bound<'py, PyAny>],
) -> PyResult<Vec<(usize, Vec<Arc<StateMethod>>)>> {
    let made: Vec<_> = start.iter().map(|step| class_of(world, &step.provider)).collect();
    let mut answers = Vec::new();
    let mut found = Vec::new();
    for (step, class) in made.iter().enumerate() {
        let Some(class) = class else {
            continue;
        };
        let methods = states_of(tools, &mut world.flows, class, &mut answers)?;
        if !methods.is_empty() {
            found.push((step, methods.into_iter().map(Arc::new).collect()));
        }
    }
    for class in loaded {
        let once = made.iter().flatten().any(|one| one.is(class));
        if !once && !states_of(tools, &mut world.flows, class, &mut Vec::new())?.is_empty() {
            stop!(
                "{}: @state needs one object for the whole app (a unit, a service or a repo), not one \
                 for each request",
                type_name(class)
            );
        }
    }
    let py = tools.py;
    for (place, class) in &world.flows.passed {
        let class = class.bind(py);
        let mut computed = false;
        for answer in &answers {
            computed |= answer.bind(py).eq(class)?;
        }
        if !computed {
            stop!(
                "{place} returns Flow[{0}]. A flow that is passed on holds an @event of the app, what a \
                 @state answers, or str, int or bool from a module. Loop over it and yield.",
                type_name(class)
            );
        }
    }
    Ok(found)
}

/// Puts `.flow` on every object with a `@state` method.
pub(super) fn bind(py: Python<'_>, app: &App, values: &Made, asks: bool) -> PyResult<Option<Arc<States>>> {
    if app.states.is_empty() {
        return Ok(None);
    }
    let limits = &app.limits;
    let deadline = limits.request_deadline.as_secs_f64();
    let states = States::new(limits.max_states, limits.state_readers, deadline, asks);
    let mut number = 0;
    for (step, methods) in &app.states {
        let object = values[*step].bind(py);
        for spec in methods {
            let method = spec.function.bind(py).call_method1("__get__", (object, object.get_type()))?;
            let bound = BoundState::new(states.clone(), spec.clone(), number, method.unbind());
            if object.setattr(spec.name.as_str(), Bound::new(py, bound)?).is_err() {
                stop!(
                    "{}: @state needs to set `{}` on its object. Remove __slots__ or frozen=True.",
                    type_name(object.get_type().as_any()),
                    spec.name
                );
            }
            number += 1;
        }
    }
    Ok(Some(states))
}
