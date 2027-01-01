//! Cold callback execution, error reporting, and deferred cleanup helpers for `run`.

use std::sync::atomic::Ordering;

use pyo3::exceptions::{PyKeyboardInterrupt, PySystemExit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use super::fds::Watcher;
use super::gil::drop_py;
use super::handle::{Failed, Handle, has_weakrefs};
use super::os::{Poller, READ};
use super::schedule::{cancel_watcher, now};
use super::{LocalState, LoopCore, Ready};

pub(super) const LONGEST_WAIT: f64 = 24.0 * 3600.0;

pub(super) enum PrepareSlow {
    Compact(Vec<Py<PyAny>>),
    Head(Py<PyAny>),
}

pub(super) enum PendingWatch {
    Callback(i32, u32, u32, Py<PyAny>),
    ServerDrain(i32, u32, u32, Py<crate::host::Server>, Py<PyAny>),
    ModuleDrain(i32, u32, u32, Py<PyAny>),
}

impl PendingWatch {
    fn meta(&self) -> (i32, u32, u32) {
        match self {
            Self::Callback(fd, generation, side, _)
            | Self::ServerDrain(fd, generation, side, _, _)
            | Self::ModuleDrain(fd, generation, side, _) => (*fd, *generation, *side),
        }
    }

    fn handle(&self) -> &Py<PyAny> {
        match self {
            Self::Callback(_, _, _, handle)
            | Self::ModuleDrain(_, _, _, handle)
            | Self::ServerDrain(_, _, _, _, handle) => handle,
        }
    }

    fn dispose(self, py: Python<'_>) {
        match self {
            Self::Callback(_, _, _, handle) | Self::ModuleDrain(_, _, _, handle) => drop_py(py, handle),
            Self::ServerDrain(_, _, _, server, handle) => {
                drop_py(py, server);
                drop_py(py, handle);
            }
        }
    }
}

#[inline]
pub(super) fn timer_timeout(state: &LocalState, stopping: bool) -> Option<f64> {
    if !state.ready.is_empty() || stopping {
        return Some(0.0);
    }
    state.timers.first().map(|timer| {
        if timer.when.is_nan() {
            LONGEST_WAIT
        } else {
            (timer.when - now()).clamp(0.0, LONGEST_WAIT)
        }
    })
}

#[inline]
fn watcher_handle_ptr(watcher: &Watcher) -> Option<*mut pyo3::ffi::PyObject> {
    match watcher {
        Watcher::Callback(handle) | Watcher::ModuleDrain(handle) => Some(handle.as_ptr()),
        Watcher::ServerDrain(pair) => Some(pair.1.as_ptr()),
        Watcher::Transport(_) => None,
    }
}

#[cold]
#[inline(never)]
pub(super) fn prepare_slow(py: Python<'_>, core: &LoopCore, stopping: bool, slow: PrepareSlow) -> Option<f64> {
    match slow {
        PrepareSlow::Compact(non_native) => {
            let cancelled_before = core.cancelled.load(Ordering::Relaxed);
            let mut gone_ptrs = Vec::new();
            for handle in &non_native {
                if py_is_cancelled(py, handle) {
                    gone_ptrs.push(handle.as_ptr() as usize);
                }
            }
            gone_ptrs.sort_unstable();
            gone_ptrs.dedup();
            let timeout = core.local.with(py, |state| {
                let mut removed = 0usize;
                state.timers.compact(
                    |handle| {
                        let gone = native_cancelled(py, handle).unwrap_or_else(|| gone_ptrs.binary_search(&(handle.as_ptr() as usize)).is_ok());
                        if gone {
                            removed += 1;
                        }
                        gone
                    },
                    &mut state.trash,
                );
                if core.cancelled.compare_exchange(cancelled_before, 0, Ordering::Relaxed, Ordering::Relaxed).is_err() {
                    let _ = core.cancelled.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| Some(count.saturating_sub(removed)));
                }
                timer_timeout(state, stopping)
            });
            for handle in non_native {
                drop_py(py, handle);
            }
            timeout
        }
        PrepareSlow::Head(mut head) => loop {
            let gone = py_is_cancelled(py, &head);
            let next = core.local.with(py, |state| {
                if gone && state.timers.first().is_some_and(|timer| timer.handle.as_ptr() == head.as_ptr()) {
                    state.trash.extend(state.timers.pop().map(|popped| popped.handle));
                    let _ = core.cancelled.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| count.checked_sub(1));
                } else if !gone {
                    return Ok(timer_timeout(state, stopping));
                }
                while let Some(timer) = state.timers.first() {
                    match native_cancelled(py, &timer.handle) {
                        Some(true) => {
                            state.trash.extend(state.timers.pop().map(|popped| popped.handle));
                            let _ = core.cancelled.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| count.checked_sub(1));
                        }
                        Some(false) => break,
                        None => return Err(timer.handle.clone_ref(py)),
                    }
                }
                Ok(timer_timeout(state, stopping))
            });
            drop_py(py, head);
            match next {
                Ok(timeout) => return timeout,
                Err(handle) => head = handle,
            }
        },
    }
}

#[cold]
#[inline(never)]
pub(super) fn collect_slow(py: Python<'_>, core: &LoopCore, poller: &Poller, pending: Vec<PendingWatch>) -> usize {
    for entry in pending {
        let (fd, generation, side) = entry.meta();
        let gone = py_is_cancelled(py, entry.handle());
        core.local.with(py, |state| {
            let matches = state.fds.current(fd, generation).is_some_and(|slot| {
                let watcher = if side == READ { &slot.reader } else { &slot.writer };
                watcher.as_ref().and_then(watcher_handle_ptr) == Some(entry.handle().as_ptr())
            });
            if !matches {
                return;
            }
            if gone {
                let (old, source) = state.fds.unwatch(poller, fd, side);
                state.stale.extend(old);
                state.trash.extend(source);
            } else {
                let item = match &entry {
                    PendingWatch::Callback(_, _, _, handle) => Ready::Callback(handle.clone_ref(py)),
                    PendingWatch::ServerDrain(_, _, _, server, handle) => {
                        Ready::ServerDrain(Box::new((server.clone_ref(py), handle.clone_ref(py))))
                    }
                    PendingWatch::ModuleDrain(_, _, _, handle) => Ready::ModuleDrain(handle.clone_ref(py)),
                };
                state.ready.push_back(item);
            }
        });
        entry.dispose(py);
    }
    core.local.with(py, |state| state.ready.len())
}

#[inline]
pub(super) fn native_cancelled(py: Python<'_>, handle: &Py<PyAny>) -> Option<bool> {
    handle.bind(py).cast_exact::<Handle>().ok().map(|native| native.get().is_cancelled())
}

#[cold]
#[inline(never)]
pub(super) fn py_is_cancelled(py: Python<'_>, handle: &Py<PyAny>) -> bool {
    handle.bind(py).getattr(intern!(py, "_cancelled")).and_then(|cancelled| cancelled.is_truthy()).unwrap_or(false)
}

#[cold]
#[inline(never)]
fn report_error(core: &Bound<'_, LoopCore>, handle: &Py<PyAny>, error: PyErr) -> PyResult<()> {
    let py = core.py();
    if error.is_instance_of::<PyKeyboardInterrupt>(py) || error.is_instance_of::<PySystemExit>(py) {
        return Err(error);
    }
    let context = PyDict::new(py);
    context.set_item(intern!(py, "message"), "Exception in callback")?;
    context.set_item(intern!(py, "exception"), error.into_value(py))?;
    context.set_item(intern!(py, "handle"), handle)?;
    core.call_method1(intern!(py, "call_exception_handler"), (context,))?;
    Ok(())
}

#[cold]
#[inline(never)]
#[allow(clippy::boxed_local)]
fn report(core: &Bound<'_, LoopCore>, handle: &Bound<'_, Handle>, failed: Box<Failed>) -> PyResult<()> {
    let py = core.py();
    let Failed { error, call } = *failed;
    if error.is_instance_of::<PyKeyboardInterrupt>(py) || error.is_instance_of::<PySystemExit>(py) {
        call.dispose(py);
        return Err(error);
    }
    let args = call.args.tuple(py)?;
    let source = py.import("asyncio.format_helpers")?.call_method1("_format_callback_source", (&call.callback, args))?;
    call.dispose(py);
    let context = PyDict::new(py);
    context.set_item(intern!(py, "message"), format!("Exception in callback {source}"))?;
    context.set_item(intern!(py, "exception"), error.into_value(py))?;
    context.set_item(intern!(py, "handle"), handle)?;
    core.call_method1(intern!(py, "call_exception_handler"), (context,))?;
    Ok(())
}

#[cold]
#[inline(never)]
fn run_python_handle(py: Python<'_>, handle: Py<PyAny>) -> PyResult<()> {
    let bound = handle.bind(py);
    let res = if !bound.getattr(intern!(py, "_cancelled"))?.is_truthy()? {
        bound.call_method0(intern!(py, "_run"))?;
        Ok(())
    } else {
        Ok(())
    };
    drop_py(py, handle);
    res
}

#[inline]
pub(super) fn run_callback(core: &Bound<'_, LoopCore>, handle: Py<PyAny>, debug: bool) -> PyResult<()> {
    let py = core.py();
    if debug {
        let res = run_timed(core, handle.bind(py));
        drop_py(py, handle);
        return res;
    }
    let inner = core.get();
    if let Ok(native) = handle.bind(py).cast_exact::<Handle>() {
        // SAFETY: `handle` is still alive and `cast_exact::<Handle>` just succeeded.
        let unique_one_shot = unsafe { pyo3::ffi::Py_REFCNT(handle.as_ptr()) } == 1
            && native.get().is_one_shot()
            && !unsafe { has_weakrefs(handle.as_ptr()) };
        let outcome = if unique_one_shot { native.get().run_owned(py) } else { native.get().run(py) };
        match outcome {
            Ok(()) => {
                // SAFETY: `handle` is still alive; check both refcount and weakrefs to avoid aliasing.
                let poolable = unsafe { pyo3::ffi::Py_REFCNT(handle.as_ptr()) } == 1
                    && !unsafe { has_weakrefs(handle.as_ptr()) }
                    && (unique_one_shot || native.get().try_reset_for_pool(py));
                if poolable {
                    let pooled = unsafe { handle.into_bound(py).cast_into_unchecked::<Handle>() }.unbind();
                    let overflow = inner.local.with(py, |state| {
                        if state.handle_pool.len() < super::HANDLE_POOL_CAP {
                            state.handle_pool.push(pooled);
                            None
                        } else {
                            Some(pooled)
                        }
                    });
                    if let Some(leftover) = overflow {
                        drop_py(py, leftover);
                    }
                } else {
                    drop_py(py, handle);
                }
                Ok(())
            }
            Err(failed) => {
                let res = report(core, native, failed);
                drop_py(py, handle);
                res
            }
        }
    } else {
        run_python_handle(py, handle)
    }
}

#[cold]
#[inline(never)]
fn run_timed(core: &Bound<'_, LoopCore>, handle: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = core.py();
    core.setattr(intern!(py, "_current_handle"), handle)?;
    let before = now();
    let result = match handle.cast_exact::<Handle>() {
        Ok(native) => match native.get().run(py) {
            Ok(()) => Ok(()),
            Err(failed) => report(core, native, failed),
        },
        Err(_) => {
            if !handle.getattr(intern!(py, "_cancelled"))?.is_truthy()? {
                handle.call_method0(intern!(py, "_run"))?;
            }
            Ok(())
        }
    };
    let took = now() - before;
    core.setattr(intern!(py, "_current_handle"), py.None())?;
    result?;
    if took >= core.getattr(intern!(py, "slow_callback_duration"))?.extract::<f64>()? {
        core.call_method1(intern!(py, "_slow"), (handle, took))?;
    }
    Ok(())
}

#[cold]
#[inline(never)]
pub(super) fn drain_trash(py: Python<'_>, trash: &mut Vec<Py<PyAny>>) {
    for obj in trash.drain(..) {
        drop_py(py, obj);
    }
    if trash.capacity() > 256 {
        trash.shrink_to(64);
    }
}

#[cold]
#[inline(never)]
pub(super) fn flush_stale(py: Python<'_>, stale: &mut Vec<Watcher>) -> PyResult<()> {
    let mut result = Ok(());
    for watcher in stale.drain(..) {
        if result.is_ok()
            && let Err(err) = cancel_watcher(py, watcher)
        {
            result = Err(err);
        }
    }
    if stale.capacity() > 64 {
        stale.shrink_to(16);
    }
    result
}

#[cold]
#[inline(never)]
pub(super) fn drain_server(core: &Bound<'_, LoopCore>, server: Py<crate::host::Server>, handle: Py<PyAny>) -> PyResult<()> {
    let py = core.py();
    let cancelled = native_cancelled(py, &handle).unwrap_or_else(|| py_is_cancelled(py, &handle));
    let res = if !cancelled { crate::host::Server::drain(server.bind(py)) } else { Ok(()) };
    drop_py(py, server);
    if let Err(error) = res {
        let rep = report_error(core, &handle, error);
        drop_py(py, handle);
        rep
    } else {
        drop_py(py, handle);
        Ok(())
    }
}

#[cold]
#[inline(never)]
pub(super) fn drain_module(core: &Bound<'_, LoopCore>, handle: Py<PyAny>) -> PyResult<()> {
    let py = core.py();
    let cancelled = native_cancelled(py, &handle).unwrap_or_else(|| py_is_cancelled(py, &handle));
    let res = if !cancelled { crate::host::module_drain(py) } else { Ok(()) };
    if let Err(error) = res {
        let rep = report_error(core, &handle, error);
        drop_py(py, handle);
        rep
    } else {
        drop_py(py, handle);
        Ok(())
    }
}
