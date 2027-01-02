//! `@state` methods: found on the classes of the app and checked at its start.
//! Their `on` events are registered as `Flow[T]`, so sends reach them.

use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::{PyTuple, PyType};

use super::contract::travel;
use super::tools::{Parameter, Tools, type_name};
use crate::errors::stop;
use crate::bridge::promise::Promise;
use crate::flows::FlowTypes;

const MARK: &str = "__vector2_state__";
/// The longest pause between two runs, in seconds.
const MOST_PAUSE: f64 = 3600.0;

/// One `@state` method of a class.
pub(crate) struct StateMethod {
    pub name: String,
    pub function: Py<PyAny>,
    /// The injected `Flow[T]` of each event of `on`.
    pub on: Vec<Py<PyAny>>,
    pub shared: bool,
    /// The least seconds between two runs.
    pub at_most: f64,
    /// What its readers get of the value.
    pub promise: Option<Promise>,
}

/// The `@state` methods of `class` and its bases, read and checked.
pub(crate) fn states_of<'py>(
    tools: &Tools<'py>,
    flows: &mut FlowTypes<'py>,
    class: &Bound<'py, PyAny>,
    answers: &mut Vec<Py<PyAny>>,
) -> PyResult<Vec<StateMethod>> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for one in class.cast::<PyType>()?.mro() {
        for item in one.getattr("__dict__")?.call_method0("items")?.try_iter()? {
            let (name, member): (String, Bound<'py, PyAny>) = item?.extract()?;
            // The first class that writes the name wins, marked or not.
            if !seen.insert(name.clone()) || name.starts_with("__") {
                continue;
            }
            let Some(mark) = one.getattr("__dict__")?.get_item(&name)?.getattr_opt(MARK)? else {
                continue;
            };
            let place = format!("{}.{name}", type_name(class));
            found.push(read(tools, flows, name, &member, &mark, &place, answers)?);
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

fn read<'py>(
    tools: &Tools<'py>,
    flows: &mut FlowTypes<'py>,
    name: String,
    member: &Bound<'py, PyAny>,
    mark: &Bound<'py, PyAny>,
    place: &str,
    answers: &mut Vec<Py<PyAny>>,
) -> PyResult<StateMethod> {
    let py = tools.py;
    let function = member.getattr_opt("__wrapped__")?;
    let Some(function) = function.filter(|one| tools.is_coroutine(one).unwrap_or(false)) else {
        stop!("{place}: @state goes on an `async def` method, as its top decorator");
    };
    for other in ["__vector_operation__", "__vector_direct__", "__vector_hook__"] {
        if member.hasattr(other)? {
            stop!(
                "{place}: @state does not go with a route, a @db function or a start hook. Write it on \
                 a plain method, and call that from the route."
            );
        }
    }
    let hints = tools.hints(&function, place)?;
    for parameter in tools.parameters(&function)?.into_iter().skip(1) {
        let here = format!("{place}({})", parameter.name);
        if parameter.kind != Parameter::PLAIN {
            stop!("{here}: use plain parameters, without *, ** or /");
        }
        let Some(hint) = hints.get_item(&parameter.name)? else {
            stop!("{here} needs a type");
        };
        if tools.injected(&hint)?.is_some() || type_name(&hint) == "Caller" {
            stop!(
                "{here}: a state gets values only, which are part of its key. It runs for the tenant \
                 (and the user) of its readers: pass what it needs from the handler."
            );
        }
        travel(tools, &hint, &here)?;
    }
    tools.check_answer(&hints, place)?;
    let answer = hints.get_item("return")?.expect("checked");
    if answer.is_none() {
        stop!("{place}: a state answers a value");
    }
    let promise = Promise::of(tools, &answer, place)?;
    answers.push(answer.unbind());
    let on = mark.getattr("on")?;
    let events: Vec<Bound<'py, PyAny>> = match on.cast::<PyTuple>() {
        Ok(several) => several.iter().collect(),
        Err(_) if on.is_none() => Vec::new(),
        Err(_) => vec![on],
    };
    if events.is_empty() {
        stop!("{place}: say when to compute again, such as @state(on=OrderPlaced)");
    }
    let flow = py.import("vector2")?.getattr("Flow")?;
    let mut read = Vec::with_capacity(events.len());
    for event in events {
        let hint = flow.get_item(&event)?;
        let class = flows.class_of(tools, &hint, place)?;
        let value = class.and_then(|class| flows.value(&class));
        let Some(value) = value else {
            stop!("{place}: on= takes @event classes");
        };
        read.push(value.unbind());
    }
    let at_most: f64 = mark.getattr("at_most")?.extract()?;
    if !(at_most > 0.0 && at_most <= MOST_PAUSE) {
        stop!("{place}: at_most is the least seconds between two runs, above 0 and up to {MOST_PAUSE}");
    }
    let shared = mark.getattr("shared")?.is_truthy()?;
    Ok(StateMethod { name, function: function.unbind(), on: read, shared, at_most, promise })
}
