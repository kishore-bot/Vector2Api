//! One turn of the loop, as `_run_once` of asyncio: wait for the fds, then the
//! timers that are due, then only what was ready at that moment.

use std::sync::atomic::{Ordering, fence};

use pyo3::exceptions::{PyKeyboardInterrupt, PySystemExit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use rustix::event::epoll;

use super::handle::{Failed, Handle, lock};
use super::poll::{Poller, READ, WRITE};
use super::schedule::{closed, now};
use super::{LoopCore, State};

/// As `MAXIMUM_SELECT_TIMEOUT` of asyncio.
const LONGEST_WAIT: f64 = 24.0 * 3600.0;
const CLOCK_RESOLUTION: f64 = 1e-9;
/// As asyncio: the heap is rebuilt when more than half of so many are cancelled.
const COMPACT_FROM: usize = 100;

fn is_cancelled_timer(py: Python<'_>, handle: &Py<PyAny>) -> bool {
    let handle = handle.bind(py);
    match handle.cast_exact::<Handle>() {
        Ok(native) => native.get().is_cancelled(),
        // A `TimerHandle` of asyncio, from debug mode: `_cancelled` is a slot of it.
        Err(_) => handle.getattr(intern!(py, "_cancelled")).and_then(|cancelled| cancelled.is_truthy()).unwrap_or(false),
    }
}

/// Takes cancelled timers out, and says how long the next wait may be.
fn prepare(py: Python<'_>, core: &LoopCore, state: &mut State, stopping: bool, trash: &mut Vec<Py<PyAny>>) -> Option<f64> {
    let cancelled = core.cancelled.load(Ordering::Relaxed);
    if state.timers.len() > COMPACT_FROM && cancelled > state.timers.len() / 2 {
        state.timers.compact(|handle| is_cancelled_timer(py, handle), trash);
        core.cancelled.store(0, Ordering::Relaxed);
    } else {
        while state.timers.first().is_some_and(|timer| is_cancelled_timer(py, &timer.handle)) {
            trash.extend(state.timers.pop().map(|timer| timer.handle));
            let _ = core.cancelled.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| count.checked_sub(1));
        }
    }
    if !state.ready.is_empty() || stopping {
        return Some(0.0);
    }
    state.timers.first().map(|timer| (timer.when - now()).clamp(0.0, LONGEST_WAIT))
}

/// Waits for events. The GIL is given away only when the wait can block.
fn wait(py: Python<'_>, core: &LoopCore, poller: &Poller, events: &mut Vec<epoll::Event>, mut timeout: Option<f64>) -> PyResult<()> {
    if timeout != Some(0.0) {
        // Who adds work after this look sees the flag and wakes the loop.
        core.parked.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        if !lock(&core.state).ready.is_empty() {
            timeout = Some(0.0);
        }
    }
    let waited = if timeout == Some(0.0) {
        poller.wait(events, timeout)
    } else {
        // SAFETY: nothing of Python is touched until the thread state is back.
        let thread = unsafe { pyo3::ffi::PyEval_SaveThread() };
        let waited = poller.wait(events, timeout);
        unsafe { pyo3::ffi::PyEval_RestoreThread(thread) };
        waited
    };
    core.parked.store(false, Ordering::SeqCst);
    match waited {
        Err(error) if error.kind() != std::io::ErrorKind::Interrupted => Err(error.into()),
        // A signal: its handler runs here, as between two lines of Python.
        _ => py.check_signals(),
    }
}

/// Puts what the events and the clock make ready into the queue.
fn collect(py: Python<'_>, core: &LoopCore, poller: &Poller, events: &[epoll::Event], trash: &mut Vec<Py<PyAny>>) -> usize {
    let mut state = lock(&core.state);
    let state = &mut *state;
    for event in events {
        let Some((fd, generation, happened)) = poller.read(event) else {
            continue;
        };
        for side in [READ, WRITE] {
            let Some(slot) = state.fds.current(fd, generation) else {
                break;
            };
            let handle = if side == READ { &slot.reader } else { &slot.writer };
            let Some(handle) = handle.as_ref().filter(|_| happened & side != 0) else {
                continue;
            };
            if is_cancelled_timer(py, handle) {
                // Cancelled by who got it from `_add_reader`: no more watched.
                let (old, source) = state.fds.unwatch(poller, fd, side);
                trash.extend(old.into_iter().chain(source));
            } else {
                state.ready.push_back(handle.clone_ref(py));
            }
        }
    }
    let end = now() + CLOCK_RESOLUTION;
    while state.timers.first().is_some_and(|timer| timer.when < end) {
        if let Some(timer) = state.timers.pop() {
            if let Ok(handle) = timer.handle.bind(py).cast_exact::<Handle>() {
                handle.get().unscheduled();
            }
            state.ready.push_back(timer.handle);
        }
    }
    state.ready.len()
}

fn report(core: &Bound<'_, LoopCore>, handle: &Bound<'_, Handle>, failed: Failed) -> PyResult<()> {
    let py = core.py();
    let Failed { error, call } = failed;
    if error.is_instance_of::<PyKeyboardInterrupt>(py) || error.is_instance_of::<PySystemExit>(py) {
        return Err(error);
    }
    let source = py.import("asyncio.format_helpers")?.call_method1("_format_callback_source", (&call.callback, call.args.tuple(py)?))?;
    let context = PyDict::new(py);
    context.set_item(intern!(py, "message"), format!("Exception in callback {source}"))?;
    context.set_item(intern!(py, "exception"), error.into_value(py))?;
    context.set_item(intern!(py, "handle"), handle)?;
    core.call_method1(intern!(py, "call_exception_handler"), (context,))?;
    Ok(())
}

/// A handle of asyncio goes its own way: `_run` reports its errors.
fn run_handle(core: &Bound<'_, LoopCore>, handle: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = core.py();
    match handle.cast_exact::<Handle>() {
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
    }
}

/// Debug mode: a slow callback is named in the log.
fn run_timed(core: &Bound<'_, LoopCore>, handle: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = core.py();
    core.setattr(intern!(py, "_current_handle"), handle)?;
    let before = now();
    let result = run_handle(core, handle);
    let took = now() - before;
    core.setattr(intern!(py, "_current_handle"), py.None())?;
    result?;
    if took >= core.getattr(intern!(py, "slow_callback_duration"))?.extract::<f64>()? {
        core.call_method1(intern!(py, "_slow"), (handle, took))?;
    }
    Ok(())
}

pub(super) fn run_once(core: &Bound<'_, LoopCore>) -> PyResult<()> {
    let py = core.py();
    let inner = core.get();
    let stopping = core.getattr(intern!(py, "_stopping"))?.is_truthy()?;
    let mut trash = Vec::new();
    let (poller, mut events, timeout) = {
        let mut state = lock(&inner.state);
        let poller = state.poller.clone().ok_or_else(closed)?;
        let timeout = prepare(py, inner, &mut state, stopping, &mut trash);
        state.fds.flush(&poller);
        (poller, std::mem::take(&mut state.events.0), timeout)
    };
    trash.clear();
    let waited = wait(py, inner, &poller, &mut events, timeout);
    let todo = match waited {
        Ok(()) => collect(py, inner, &poller, &events, &mut trash),
        Err(_) => 0,
    };
    lock(&inner.state).events.0 = events;
    drop(trash);
    waited?;
    let debug = inner.debug.load(Ordering::Relaxed);
    for _ in 0..todo {
        // One at a time: what is left stays when an interrupt leaves the loop.
        let Some(handle) = lock(&inner.state).ready.pop_front() else {
            break;
        };
        let handle = handle.into_bound(py);
        if debug { run_timed(core, &handle)? } else { run_handle(core, &handle)? }
    }
    Ok(())
}
