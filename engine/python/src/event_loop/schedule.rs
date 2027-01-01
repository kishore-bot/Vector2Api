//! `call_soon`, `call_soon_threadsafe`, timers, and fd watchers.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use pyo3::exceptions::{PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;

use super::args::Given;
use super::fds::Watcher;
use super::gil;
use super::handle::{Call, Handle};
use super::os::{self, READ, WRITE};
use super::tcp::TcpTransport;
use super::{LoopCore, Ready};

pub(super) fn closed() -> PyErr {
    PyRuntimeError::new_err("Event loop is closed")
}

#[inline]
pub(super) fn now() -> f64 {
    os::monotonic_now()
}

#[inline]
fn check_open(core: &LoopCore) -> PyResult<()> {
    if core.closed.load(Ordering::Relaxed) { Err(closed()) } else { Ok(()) }
}

#[inline]
fn debugging(core: &LoopCore) -> bool {
    core.debug.load(Ordering::Relaxed)
}

#[inline(never)]
fn push_local_new(core: &LoopCore, py: Python<'_>, call: Call, context: Py<PyAny>) -> PyResult<Py<PyAny>> {
    let handle: Py<PyAny> = Py::new(py, Handle::new(call, context, None))?.into_any();
    core.local.with(py, |state| state.ready.push_back(Ready::Callback(handle.clone_ref(py))));
    Ok(handle)
}

#[inline]
pub(super) fn push_local(core: &LoopCore, py: Python<'_>, call: Call, context: Py<PyAny>) -> PyResult<Py<PyAny>> {
    let mut call_slot = Some(call);
    let mut ctx_slot = Some(context);
    let made = core.local.with(py, |state| {
        let handle = state.handle_pool.pop()?;
        let call = call_slot.take().expect("filled");
        let context = ctx_slot.take().expect("filled");
        handle.get().reuse(py, call, context);
        let obj = handle.into_any();
        state.ready.push_back(Ready::Callback(obj.clone_ref(py)));
        Some(obj)
    });
    if let Some(obj) = made {
        return Ok(obj);
    }
    push_local_new(core, py, call_slot.expect("filled"), ctx_slot.expect("filled"))
}

#[inline]
fn soon<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    push_local(core.get(), given.py, given.call(0)?, given.context_or_copy()?)
}

pub(super) fn call_soon<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    check_open(core.get())?;
    if debugging(core.get()) {
        return given.forward(core, "call_soon");
    }
    soon(core, given)
}

pub(super) fn call_soon_threadsafe<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    let inner = core.get();
    check_open(inner)?;
    if debugging(inner) {
        return given.forward(core, "call_soon_threadsafe");
    }
    let py = given.py;
    if inner.is_loop_thread() {
        return soon(core, given);
    }
    let handle = Py::new(py, Handle::new(given.call(0)?, given.context_or_copy()?, None))?.into_any();
    inner.push_cross(handle.clone_ref(py));
    Ok(handle)
}

fn timer<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>, when: f64) -> PyResult<Py<PyAny>> {
    let py = given.py;
    let inner = core.get();
    // No number never comes. By its sign it could stand before every time, and no timer
    // behind it would run.
    let when = if when.is_nan() { f64::INFINITY } else { when };
    if debugging(inner) {
        let context = given.context();
        let made = core.call_method1("_call_at_debug", (when, given.fixed(1), given.args_tuple()?, context))?;
        return Ok(made.unbind());
    }
    let count = Arc::clone(&inner.cancelled);
    let handle = Py::new(py, Handle::new(given.call(1)?, given.context_or_copy()?, Some((when, count))))?.into_any();
    inner.local.with(py, |state| state.timers.push(when, handle.clone_ref(py)));
    Ok(handle)
}

pub(super) fn call_later<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    let delay = given.fixed(0);
    if delay.is_none() {
        return Err(PyTypeError::new_err("delay must not be None"));
    }
    let delay: f64 = delay.extract()?;
    check_open(core.get())?;
    timer(core, given, now() + delay)
}

pub(super) fn call_at<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    let when = given.fixed(0);
    if when.is_none() {
        return Err(PyTypeError::new_err("when cannot be None"));
    }
    let when: f64 = when.extract()?;
    check_open(core.get())?;
    timer(core, given, when)
}

/// The fd of a number or of an object with `fileno()`; -1 when it is closed.
fn fd_of(core: &LoopCore, py: Python<'_>, file: &Bound<'_, PyAny>) -> PyResult<i32> {
    if file.is_instance_of::<pyo3::types::PyInt>() {
        return file.extract::<i32>();
    }
    let invalid = || PyValueError::new_err(format!("Invalid file object: {file}"));
    let fd: i32 = file.call_method0("fileno").and_then(|fd| fd.extract()).map_err(|_| invalid())?;
    if fd < 0 {
        return core.local.with(py, |state| state.fds.of(file)).ok_or_else(invalid);
    }
    Ok(fd)
}

/// Cancels a replaced callback handle outside `local` borrows.
pub(super) fn cancel_watcher(py: Python<'_>, watcher: Watcher) -> PyResult<()> {
    let handle = match watcher {
        Watcher::Callback(handle) | Watcher::ModuleDrain(handle) => handle,
        Watcher::ServerDrain(pair) => pair.1,
        Watcher::Transport(_) => return Ok(()),
    };
    match handle.bind(py).cast_exact::<Handle>() {
        Ok(native) => native.get().cancel_now(py),
        Err(_) => drop(handle.call_method0(py, "cancel")?),
    }
    Ok(())
}

fn native_watcher(py: Python<'_>, given: &Given<'_, '_>, handle: &Py<PyAny>) -> Option<Watcher> {
    if !given.rest.is_empty() {
        return None;
    }
    let cb = given.fixed(1);
    if unsafe { pyo3::ffi::PyCFunction_Check(cb.as_ptr()) } == 0 {
        return None;
    }
    let self_ptr = unsafe { pyo3::ffi::PyCFunction_GetSelf(cb.as_ptr()) };
    if self_ptr.is_null() {
        return None;
    }
    let owner = unsafe { Bound::from_borrowed_ptr(py, self_ptr) };
    if let Ok(server) = owner.cast_exact::<crate::host::Server>() {
        let name = cb.getattr(pyo3::intern!(py, "__name__")).ok()?;
        if name.eq("drain").unwrap_or(false) {
            return Some(Watcher::ServerDrain(Box::new((
                server.clone().unbind(),
                handle.clone_ref(py),
            ))));
        }
    } else if let Ok(module) = owner.cast_exact::<pyo3::types::PyModule>()
        && module.name().ok().is_some_and(|n| n == "vector2._engine")
    {
        let name = cb.getattr(pyo3::intern!(py, "__name__")).ok()?;
        if name.eq("module_drain").unwrap_or(false) {
            return Some(Watcher::ModuleDrain(handle.clone_ref(py)));
        }
    }
    None
}

fn add<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>, side: u32) -> PyResult<Py<PyAny>> {
    let py = given.py;
    check_open(core.get())?;
    let file = given.fixed(0);
    let fd = fd_of(core.get(), py, &file)?;
    let debug = debugging(core.get());
    let handle = if debug {
        let events = py.import("asyncio.events")?;
        events.call_method1("Handle", (given.fixed(1), given.args_tuple()?, core, given.context()))?.unbind()
    } else {
        Py::new(py, Handle::watching(given.call(1)?, given.context_or_copy()?))?.into_any()
    };
    let watcher = if !debug && side == READ {
        native_watcher(py, given, &handle).unwrap_or_else(|| Watcher::Callback(handle.clone_ref(py)))
    } else {
        Watcher::Callback(handle.clone_ref(py))
    };
    let source = (!file.is_instance_of::<pyo3::types::PyInt>()).then(|| file.clone().unbind());
    watch_watcher(core, py, fd, side, watcher, source)?;
    Ok(handle)
}

fn watch_watcher(
    core: &Bound<'_, LoopCore>,
    py: Python<'_>,
    fd: i32,
    side: u32,
    watcher: Watcher,
    source: Option<Py<PyAny>>,
) -> PyResult<()> {
    let (old, before) = core.get().local.with(py, |state| -> PyResult<_> {
        let poller = state.poller.as_ref().ok_or_else(closed)?;
        let old = state.fds.watch(poller, fd, side, watcher)?;
        Ok((old, state.fds.set_source(fd, source)))
    })?;
    if let Some(before) = before {
        gil::drop_py(py, before);
    }
    match old {
        Some(old) => cancel_watcher(py, old),
        None => Ok(()),
    }
}

pub(super) fn watch_transport(core: &LoopCore, py: Python<'_>, fd: i32, side: u32, transport: Py<TcpTransport>) -> PyResult<()> {
    let old = core.local.with(py, |state| -> PyResult<_> {
        let poller = state.poller.as_ref().ok_or_else(closed)?;
        Ok(state.fds.watch(poller, fd, side, Watcher::Transport(transport))?)
    })?;
    match old {
        Some(old) => cancel_watcher(py, old),
        None => Ok(()),
    }
}

pub(super) fn add_reader<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    add(core, given, READ)
}

pub(super) fn add_writer<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    add(core, given, WRITE)
}

pub(super) fn remove(core: &LoopCore, file: &Bound<'_, PyAny>, side: u32) -> PyResult<bool> {
    if core.closed.load(Ordering::Relaxed) {
        return Ok(false);
    }
    let py = file.py();
    let Ok(fd) = fd_of(core, py, file) else {
        return Ok(false);
    };
    unwatch(core, py, fd, side)
}

/// Takes one side of an fd away; true when something was there.
pub(super) fn unwatch(core: &LoopCore, py: Python<'_>, fd: i32, side: u32) -> PyResult<bool> {
    let (old, source) = core.local.with(py, |state| {
        let Some(poller) = state.poller.as_ref() else {
            return (None, None);
        };
        state.fds.unwatch(poller, fd, side)
    });
    if let Some(source) = source {
        gil::drop_py(py, source);
    }
    match old {
        Some(old) => cancel_watcher(py, old).map(|()| true),
        None => Ok(false),
    }
}
