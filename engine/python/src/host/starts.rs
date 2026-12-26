//! The services that modules have the engine call at a start: `prepare` before
//! the `on_open` hooks, for the server and for a command, and `ready` before the
//! port of the server is open. `vector2._loop` waits for each one, in turn.

use pyo3::prelude::*;
use pyo3::types::PyTuple;

use super::asking::ask;
use super::modules::{Plan, current};
use crate::errors::{StartupError, stop};

/// `(module, service)` of each module that names a service for `kind`, which is
/// "prepare" or "ready". The modules must be open.
pub(super) fn starts(plan: Option<&Plan>, kind: &str) -> PyResult<Vec<(String, String)>> {
    let ready = match kind {
        "prepare" => false,
        "ready" => true,
        _ => stop!("there is no start step {kind}"),
    };
    let Some(plan) = plan else {
        return Ok(Vec::new());
    };
    Ok(plan.starts(&*current()?, ready))
}

/// Calls the start service of one module with `[]`. Also a private one.
pub(super) fn start<'py>(py: Python<'py>, module: &str, service: &str) -> PyResult<Bound<'py, PyAny>> {
    let running = py.import("asyncio")?.call_method0("get_running_loop")?;
    let set = current()?;
    let target = set
        .target_of(module, service)
        .map_err(|error| StartupError::new_err(error.to_string()))?;
    ask(&running, &set, target, &PyTuple::empty(py), None)
}
