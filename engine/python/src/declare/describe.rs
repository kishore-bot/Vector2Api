//! What `engine.routes/1` says about a handler beyond its route: the docstring and
//! the type of its answer. Read at startup, and only when modules are in use.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyType};
use serde_json::{Map, Value, json};
use v2_schema::{Type, schema_of};

use super::marks::UnitMark;
use super::tools::{Tools, type_name};
use crate::errors::stop;

/// The mark of a method that sends events to other servers: `(name, class)` each.
const SENDS: &str = "__vector_sends__";

/// The group of a unit on the API page and, with `sends`, the events that the
/// method sends to other servers, as `{"tag", "about", "webhooks"}`.
pub(super) fn page<'py>(
    tools: &Tools<'py>,
    unit: &UnitMark<'py>,
    class: &Bound<'py, PyAny>,
    function: &Bound<'py, PyAny>,
    place: &str,
) -> PyResult<Map<String, Value>> {
    let name = type_name(class);
    let tag = unit.tag.as_deref().unwrap_or(&name);
    // A tag is also the name of a folder in the files for Bruno.
    let bad = |c: char| c.is_control() || "/\\<>:\"|?*".contains(c);
    if tag.trim().is_empty() || tag.len() > 64 || tag.chars().any(bad) || tag.trim_matches('.').is_empty() {
        stop!("{name}: tag={tag:?} is 1 to 64 characters without / \\ < > : \" | ? *");
    }
    let about = match &unit.about {
        Some(about) => about.clone(),
        None => first_line(tools.py, class)?,
    };
    let mut page = Map::from_iter([("tag".to_owned(), tag.into()), ("about".to_owned(), about.into())]);
    let plain = function.getattr_opt("__func__")?;
    let Some(sends) = plain.as_ref().unwrap_or(function).getattr_opt(SENDS)? else {
        return Ok(page);
    };
    let mut webhooks = Vec::new();
    for one in sends.try_iter()? {
        let (event, class): (String, Bound<'py, PyType>) = one?.extract()?;
        // With the Python names: the module sends the fields by those.
        let shape = tools.shape(class.as_any(), place)?.checked().0;
        let schema: Value = serde_json::from_str(&schema_of(&shape))
            .map_err(|_| crate::errors::StartupError::new_err(format!("{place}: {event} has no JSON Schema")))?;
        let about = first_line(tools.py, class.as_any())?;
        webhooks.push(json!({"name": event, "about": about, "schema": schema}));
    }
    page.insert("webhooks".into(), webhooks.into());
    Ok(page)
}

/// The first line of the docstring that the class itself has. Not the one of a
/// base class, and not the signature that `dataclass` writes.
fn first_line(py: Python<'_>, class: &Bound<'_, PyAny>) -> PyResult<String> {
    let own = class.getattr("__dict__")?.call_method1("get", ("__doc__",))?;
    let Some(text) = own.extract::<Option<String>>()? else {
        return Ok(String::new());
    };
    let text: String = py.import("inspect")?.call_method1("cleandoc", (text,))?.extract()?;
    let line = text.lines().next().unwrap_or_default();
    let signature = line.starts_with(&format!("{}(", type_name(class)));
    Ok(if signature { String::new() } else { line.to_owned() })
}

/// The docstring without its indentation, or "" when there is none.
pub(super) fn about<'py>(py: Python<'py>, function: &Bound<'py, PyAny>) -> PyResult<String> {
    let found = py.import("inspect")?.call_method1("getdoc", (function,))?;
    Ok(found.extract::<Option<String>>()?.unwrap_or_default())
}

/// The type of the answer, made by the same code as the types that check requests.
/// None when it has no such type, such as `-> None`. That is no mistake of the
/// app: the module is then told nothing about the answer.
pub(super) fn output<'py>(tools: &Tools<'py>, hints: &Bound<'py, PyDict>, place: &str) -> Option<Type> {
    let hint = hints.get_item("return").ok().flatten()?;
    tools.shape(&hint, place).ok().map(|shape| shape.checked().0)
}

/// The type of one item of a stream: `T` of `AsyncIterator[T]`, `Flow[T]` and
/// the like. None for an item without such a type, as in [`output`].
pub(super) fn item<'py>(tools: &Tools<'py>, hints: &Bound<'py, PyDict>, place: &str) -> Option<Type> {
    let mut hint = hints.get_item("return").ok().flatten()?;
    while let Some(real) = tools.aliased(&hint).ok()? {
        hint = real;
    }
    let origin = type_name(&tools.origin(&hint).ok()??);
    let yields = [
        "AsyncIterator", "AsyncIterable", "AsyncGenerator", "Iterator", "Iterable", "Generator", "Flow",
    ];
    if !yields.contains(&&*origin) {
        return None;
    }
    let item = tools.args(&hint).ok()?.into_iter().next()?;
    tools.shape(&item, place).ok().map(|shape| shape.checked().0)
}
