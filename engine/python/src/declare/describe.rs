//! What `engine.routes/1` says about a handler beyond its route: the docstring and
//! the type of its answer. Read at startup, and only when modules are in use.

use pyo3::prelude::*;
use pyo3::types::PyDict;
use v2_schema::Type;

use super::tools::{Tools, type_name};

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
