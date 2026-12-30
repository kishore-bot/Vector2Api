//! `module_call` and `module_ask`: a call of a module service from Python.

use std::sync::Arc;

use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::PyTuple;
use v2_loader::Set;

use super::cancel::Dropped;
use super::delivery::{answer_value, listen, ready};
use super::modules::{current, not_private, target};
use crate::bridge::answers::module_error;
use crate::bridge::cells::Args;
use crate::bridge::pools;
use crate::flows::{ModuleFlow, Scope};

/// Calls a service that answers at once, and returns the value. A later answer is
/// an error: use `module_ask`.
#[pyfunction]
#[pyo3(signature = (service, args, returns = None, entry = ""))]
pub(crate) fn module_call<'py>(
    py: Python<'py>,
    service: &str,
    args: &Bound<'py, PyTuple>,
    returns: Option<Bound<'py, PyAny>>,
    entry: &str,
) -> PyResult<Bound<'py, PyAny>> {
    let set = current()?;
    let target = target(&set, service, entry)?;
    not_private(&set, target, service)?;
    let args = Args::read(args)?;
    let answer = args.with_cell(|cell| set.call_now(target, cell))?;
    let answer = answer.map_err(|error| module_error(py, error))?;
    answer_value(py, &answer, returns.as_ref())
}

/// Opens a flow service of a module. `async for` reads it, and a `@stream` that
/// returns `Flow[T]` may give it on.
#[pyfunction]
#[pyo3(signature = (service, args, entry = ""))]
pub(crate) fn module_flow(
    py: Python<'_>,
    service: &str,
    args: &Bound<'_, PyTuple>,
    entry: &str,
) -> PyResult<ModuleFlow> {
    let set = current()?;
    let target = target(&set, service, entry)?;
    not_private(&set, target, service)?;
    let tenant = Scope::tenant_here(py)?;
    let args = Args::read(args)?;
    let reader = args.with_cell(|cell| set.open_flow(target, cell, tenant.as_deref()))?;
    let reader = reader.map_err(|error| module_error(py, error))?;
    Ok(ModuleFlow::new(reader))
}

/// Calls a service that may answer later. Awaiting it gives the value.
#[pyfunction]
#[pyo3(signature = (service, args, returns = None, entry = ""))]
pub(crate) fn module_ask<'py>(
    py: Python<'py>,
    service: &str,
    args: &Bound<'py, PyTuple>,
    returns: Option<Bound<'py, PyAny>>,
    entry: &str,
) -> PyResult<Bound<'py, PyAny>> {
    if pools::here() {
        return Err(PyRuntimeError::new_err(pools::NO_LOOP));
    }
    // Kept: the import and the lookup were made at every `@db` call.
    static LOOP: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    let running = LOOP.import(py, "asyncio", "get_running_loop")?.call0()?;
    let set = current()?;
    let target = target(&set, service, entry)?;
    not_private(&set, target, service)?;
    ask(&running, &set, target, args, returns)
}

/// Starts a call of the module service `target`, and gives the future of its answer
/// on the loop `running`.
pub(super) fn ask<'py>(
    running: &Bound<'py, PyAny>,
    set: &Arc<Set>,
    target: u32,
    args: &Bound<'py, PyTuple>,
    returns: Option<Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = running.py();
    let future = running.call_method0(intern!(py, "create_future"))?;
    listen(running)?;
    let args = Args::read(args)?;
    let waiting = future.clone().unbind();
    let hint = returns.map(Bound::unbind);
    let started = args.with_cell(|cell| {
        set.call_with_cancel(
            target,
            cell,
            Box::new(move |answer| {
                ready(waiting, answer, hint);
            }),
        )
    })?;
    let cancel = started.map_err(|error| module_error(py, error))?;
    // Cancelling the future cancels the call in the module. An answer that comes
    // later is then dropped.
    if let Some(cancel) = cancel {
        future.call_method1(intern!(py, "add_done_callback"), (Py::new(py, Dropped::new(cancel))?,))?;
    }
    Ok(future)
}
