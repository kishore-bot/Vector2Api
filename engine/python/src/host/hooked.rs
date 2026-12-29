//! The guards and arounds of a route, bound at the start so that a request only
//! calls them.

use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_inject::From;

use super::make::Made;
use crate::declare::Operation;

/// What `vector2._loop.scoped` reads for a route with guards or arounds.
#[pyclass(frozen, get_all, module = "vector2._engine")]
pub(crate) struct Hooks {
    /// The `allow` methods, outermost first.
    guards: Py<PyTuple>,
    /// The `around` methods, outermost first.
    arounds: Py<PyTuple>,
    /// `Orders.get`, `GET`, `/orders/{id}`: what `Call` says.
    handler: String,
    method: String,
    path: String,
}

/// None for a route without them, which then pays nothing.
pub(super) fn of(py: Python<'_>, operation: &Operation, values: &Made) -> PyResult<Option<Py<Hooks>>> {
    let Some(chain) = &operation.hooks else {
        return Ok(None);
    };
    let bound = |places: &[From], method: &str| -> PyResult<Py<PyTuple>> {
        let one = |from: &From| match from {
            From::App(step) => values[*step as usize].bind(py).getattr(method),
            // `Draft::finish` refused everything else.
            From::Request(_) | From::Caller => unreachable!("made once for the app"),
        };
        let all = places.iter().map(one).collect::<PyResult<Vec<_>>>()?;
        Ok(PyTuple::new(py, all)?.unbind())
    };
    let hooks = Hooks {
        guards: bound(&chain.guards, "allow")?,
        arounds: bound(&chain.arounds, "around")?,
        handler: operation.name.clone(),
        method: operation.method.as_str().to_owned(),
        path: operation.path.clone(),
    };
    Py::new(py, hooks).map(Some)
}
