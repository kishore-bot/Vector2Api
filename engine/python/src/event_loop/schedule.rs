//! `call_soon`, the timers and the readers.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use pyo3::exceptions::{PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;

use super::LoopCore;
use super::args::Given;
use super::handle::{Handle, lock};
use super::poll::{READ, WRITE};

pub(super) fn closed() -> PyErr {
    PyRuntimeError::new_err("Event loop is closed")
}

pub(super) fn now() -> f64 {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    time.tv_sec as f64 + time.tv_nsec as f64 * 1e-9
}

fn check_open(core: &LoopCore) -> PyResult<()> {
    if core.closed.load(Ordering::Acquire) { Err(closed()) } else { Ok(()) }
}

fn debugging(core: &LoopCore) -> bool {
    core.debug.load(Ordering::Relaxed)
}

fn soon<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    // Made before the lock: an allocation may run a destructor.
    let handle = Py::new(given.py, Handle::new(given.call(0)?, given.context_or_copy()?, None))?.into_any();
    lock(&core.get().state).ready.push_back(handle.clone_ref(given.py));
    Ok(handle)
}

pub(super) fn call_soon<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    check_open(core.get())?;
    if debugging(core.get()) {
        return given.forward(core, "call_soon");
    }
    soon(core, given)
}

pub(super) fn call_soon_threadsafe<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>) -> PyResult<Py<PyAny>> {
    check_open(core.get())?;
    if debugging(core.get()) {
        return given.forward(core, "call_soon_threadsafe");
    }
    let handle = soon(core, given)?;
    core.get().wake();
    Ok(handle)
}

fn timer<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>, when: f64) -> PyResult<Py<PyAny>> {
    let py = given.py;
    if debugging(core.get()) {
        let context = given.context();
        let made = core.call_method1("_call_at_debug", (when, given.fixed(1), given.args_tuple()?, context))?;
        return Ok(made.unbind());
    }
    let count = Arc::clone(&core.get().cancelled);
    let handle = Py::new(py, Handle::new(given.call(1)?, given.context_or_copy()?, Some((when, count))))?.into_any();
    lock(&core.get().state).timers.push(when, handle.clone_ref(py));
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
fn fd_of(core: &LoopCore, file: &Bound<'_, PyAny>) -> PyResult<i32> {
    if let Ok(fd) = file.extract::<i32>() {
        return Ok(fd);
    }
    let invalid = || PyValueError::new_err(format!("Invalid file object: {file}"));
    let fd: i32 = file.call_method0("fileno").and_then(|fd| fd.extract()).map_err(|_| invalid())?;
    if fd < 0 {
        return lock(&core.state).fds.of(file).ok_or_else(invalid);
    }
    Ok(fd)
}

/// Cancels a handle that the table no longer holds.
fn cancel(py: Python<'_>, handle: Py<PyAny>) -> PyResult<()> {
    match handle.bind(py).cast_exact::<Handle>() {
        Ok(native) => native.get().cancel_now(),
        Err(_) => drop(handle.call_method0(py, "cancel")?),
    }
    Ok(())
}

fn add<'py>(core: &Bound<'py, LoopCore>, given: &Given<'_, 'py>, side: u32) -> PyResult<Py<PyAny>> {
    let py = given.py;
    check_open(core.get())?;
    let file = given.fixed(0);
    let fd = fd_of(core.get(), &file)?;
    let handle = if debugging(core.get()) {
        // asyncio's own handle: it knows where it was made.
        let events = py.import("asyncio.events")?;
        events.call_method1("Handle", (given.fixed(1), given.args_tuple()?, core, given.context()))?.unbind()
    } else {
        Py::new(py, Handle::new(given.call(1)?, given.context_or_copy()?, None))?.into_any()
    };
    let source = (!file.is_instance_of::<pyo3::types::PyInt>()).then(|| file.clone().unbind());
    watch(core, py, fd, side, handle.clone_ref(py), source)?;
    Ok(handle)
}

/// Puts a handle on one side of an fd and cancels the one that was there.
pub(super) fn watch(core: &Bound<'_, LoopCore>, py: Python<'_>, fd: i32, side: u32, handle: Py<PyAny>, source: Option<Py<PyAny>>) -> PyResult<()> {
    let (old, before) = {
        let mut state = lock(&core.get().state);
        let poller = state.poller.clone().ok_or_else(closed)?;
        let old = state.fds.watch(&poller, fd, side, handle)?;
        (old, state.fds.set_source(fd, source))
    };
    drop(before);
    match old {
        Some(old) => cancel(py, old),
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
    if core.closed.load(Ordering::Acquire) {
        return Ok(false);
    }
    let Ok(fd) = fd_of(core, file) else {
        return Ok(false);
    };
    unwatch(core, file.py(), fd, side)
}

/// Takes one side of an fd away; true when something was there.
pub(super) fn unwatch(core: &LoopCore, py: Python<'_>, fd: i32, side: u32) -> PyResult<bool> {
    let (old, source) = {
        let mut state = lock(&core.state);
        let Some(poller) = state.poller.clone() else {
            return Ok(false);
        };
        state.fds.unwatch(&poller, fd, side)
    };
    drop(source);
    match old {
        Some(old) => cancel(py, old).map(|()| true),
        None => Ok(false),
    }
}
