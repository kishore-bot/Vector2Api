//! Native `run_forever` and `_run_once` loop execution in Rust.

use std::sync::atomic::{Ordering, fence};

use pyo3::exceptions::{PyKeyboardInterrupt, PySystemExit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use super::fds::Watcher;
use super::gil::drop_py;
use super::handle::{Failed, Handle};
use super::os::{Event, Poller, READ, WRITE};
use super::schedule::{cancel_watcher, closed, now};
use super::{ACTIVE_CORE_PTR, LocalState, LoopCore, Ready, current_tid, tcp};

struct ActiveCoreGuard(usize);

impl Drop for ActiveCoreGuard {
    #[inline]
    fn drop(&mut self) {
        ACTIVE_CORE_PTR.store(self.0, Ordering::Relaxed);
    }
}

#[inline]
fn enter_active_core(core: &Bound<'_, LoopCore>) -> ActiveCoreGuard {
    let prev = ACTIVE_CORE_PTR.swap(core.as_ptr() as usize, Ordering::Relaxed);
    ActiveCoreGuard(prev)
}

const LONGEST_WAIT: f64 = 24.0 * 3600.0;
const CLOCK_RESOLUTION: f64 = 1e-9;
const COMPACT_FROM: usize = 100;

#[inline]
fn is_cancelled(py: Python<'_>, handle: &Py<PyAny>) -> bool {
    let handle = handle.bind(py);
    match handle.cast_exact::<Handle>() {
        Ok(native) => native.get().is_cancelled(),
        Err(_) => handle.getattr(intern!(py, "_cancelled")).and_then(|cancelled| cancelled.is_truthy()).unwrap_or(false),
    }
}

fn prepare(py: Python<'_>, core: &LoopCore, state: &mut LocalState, stopping: bool) -> Option<f64> {
    let cancelled = core.cancelled.load(Ordering::Relaxed);
    let trash = &mut state.trash;
    if state.timers.len() > COMPACT_FROM && cancelled > state.timers.len() / 2 {
        state.timers.compact(|handle| is_cancelled(py, handle), trash);
        core.cancelled.store(0, Ordering::Relaxed);
    } else {
        while state.timers.first().is_some_and(|timer| is_cancelled(py, &timer.handle)) {
            trash.extend(state.timers.pop().map(|timer| timer.handle));
            let _ = core.cancelled.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| count.checked_sub(1));
        }
    }
    if !state.ready.is_empty() || stopping {
        return Some(0.0);
    }
    state.timers.first().map(|timer| (timer.when - now()).clamp(0.0, LONGEST_WAIT))
}

fn wait(py: Python<'_>, core: &LoopCore, poller: &Poller, events: &mut Vec<Event>, mut timeout: Option<f64>, recheck_local: bool) -> PyResult<()> {
    if timeout != Some(0.0) {
        core.cross.parked.0.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let ready_now = core.cross.has_cross.0.load(Ordering::SeqCst)
            || (recheck_local && core.local.with(py, |state| !state.ready.is_empty()));
        if ready_now {
            core.cross.parked.0.store(false, Ordering::Relaxed);
            timeout = Some(0.0);
        }
    }
    let waited = if timeout == Some(0.0) {
        poller.wait(events, timeout)
    } else {
        core.in_wait.store(true, Ordering::Release);
        // SAFETY: `local` is never touched while `in_wait` is true and GIL is released.
        let thread = unsafe { pyo3::ffi::PyEval_SaveThread() };
        let waited = poller.wait(events, timeout);
        unsafe { pyo3::ffi::PyEval_RestoreThread(thread) };
        core.in_wait.store(false, Ordering::Release);
        waited
    };
    core.cross.parked.0.store(false, Ordering::SeqCst);
    match waited {
        Err(error) if error.kind() != std::io::ErrorKind::Interrupted => Err(error.into()),
        _ => py.check_signals(),
    }
}

fn collect(py: Python<'_>, core: &LoopCore, poller: &Poller, events: &[Event]) -> usize {
    core.drain_cross(py);
    core.local.with(py, |state| {
        let fds = &mut state.fds;
        let ready = &mut state.ready;
        let stale = &mut state.stale;
        let trash = &mut state.trash;
        for event in events {
            let Some((fd, generation, happened)) = poller.read(event) else {
                continue;
            };
            for side in [READ, WRITE] {
                let Some(slot) = fds.current(fd, generation) else {
                    break;
                };
                let watcher = if side == READ { &slot.reader } else { &slot.writer };
                let Some(watcher) = watcher.as_ref().filter(|_| happened & side != 0) else {
                    continue;
                };
                match watcher {
                    Watcher::Transport(transport) => {
                        let item = if side == READ {
                            Ready::TransportRead(transport.clone_ref(py))
                        } else {
                            Ready::TransportWrite(transport.clone_ref(py))
                        };
                        ready.push_back(item);
                    }
                    Watcher::Callback(handle) => {
                        if is_cancelled(py, handle) {
                            let (old, source) = fds.unwatch(poller, fd, side);
                            stale.extend(old);
                            trash.extend(source);
                        } else {
                            ready.push_back(Ready::Callback(handle.clone_ref(py)));
                        }
                    }
                    Watcher::ServerDrain(pair) => {
                        if is_cancelled(py, &pair.1) {
                            let (old, source) = fds.unwatch(poller, fd, side);
                            stale.extend(old);
                            trash.extend(source);
                        } else {
                            ready.push_back(Ready::ServerDrain(pair.0.clone_ref(py), pair.1.clone_ref(py)));
                        }
                    }
                    Watcher::ModuleDrain(handle) => {
                        if is_cancelled(py, handle) {
                            let (old, source) = fds.unwatch(poller, fd, side);
                            stale.extend(old);
                            trash.extend(source);
                        } else {
                            ready.push_back(Ready::ModuleDrain(handle.clone_ref(py)));
                        }
                    }
                }
            }
        }
        if state.timers.first().is_some() {
            let end = now() + CLOCK_RESOLUTION;
            while state.timers.first().is_some_and(|timer| timer.when < end) {
                if let Some(timer) = state.timers.pop() {
                    if let Ok(handle) = timer.handle.bind(py).cast_exact::<Handle>() {
                        handle.get().unscheduled();
                    }
                    ready.push_back(Ready::Callback(timer.handle));
                }
            }
        }
        ready.len()
    })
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
fn run_callback(core: &Bound<'_, LoopCore>, handle: Py<PyAny>, debug: bool) -> PyResult<()> {
    let py = core.py();
    if debug {
        let res = run_timed(core, handle.bind(py));
        drop_py(py, handle);
        return res;
    }
    let inner = core.get();
    if let Ok(native) = handle.bind(py).cast_exact::<Handle>() {
        // SAFETY: `handle` is still alive and `cast_exact::<Handle>` just succeeded.
        let unique_one_shot = unsafe { pyo3::ffi::Py_REFCNT(handle.as_ptr()) } == 1 && native.get().is_one_shot();
        let outcome = if unique_one_shot { native.get().run_owned(py) } else { native.get().run(py) };
        match outcome {
            Ok(()) => {
                let poolable = unsafe { pyo3::ffi::Py_REFCNT(handle.as_ptr()) } == 1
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
fn drain_trash(py: Python<'_>, trash: Vec<Py<PyAny>>) {
    for obj in trash {
        drop_py(py, obj);
    }
}

#[cold]
#[inline(never)]
fn flush_stale(py: Python<'_>, stale: Vec<Watcher>) -> PyResult<()> {
    for watcher in stale {
        cancel_watcher(py, watcher)?;
    }
    Ok(())
}

#[cold]
#[inline(never)]
fn drain_server(core: &Bound<'_, LoopCore>, server: Py<crate::host::Server>, handle: Py<PyAny>) -> PyResult<()> {
    let py = core.py();
    let cancelled = is_cancelled(py, &handle);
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
fn drain_module(core: &Bound<'_, LoopCore>, handle: Py<PyAny>) -> PyResult<()> {
    let py = core.py();
    let cancelled = is_cancelled(py, &handle);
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

#[cold]
#[inline(never)]
fn reclaim_local(state: &mut LocalState) {
    state.fds.reclaim();
    if state.ready.is_empty() && state.ready.capacity() > 1024 {
        state.ready.shrink_to(256);
    }
    if state.pending_writes.is_empty() && state.pending_writes.capacity() > 256 {
        state.pending_writes.shrink_to(64);
    }
    if state.trash.is_empty() && state.trash.capacity() > 256 {
        state.trash.shrink_to(64);
    }
    if state.stale.is_empty() && state.stale.capacity() > 64 {
        state.stale.shrink_to(16);
    }
    let ecap = state.events.0.capacity();
    if ecap > super::EVENTS_INIT * 2 && state.ready.is_empty() {
        state.events.0.shrink_to(super::EVENTS_INIT);
    }
}

fn run_once_inner(core: &Bound<'_, LoopCore>, cached_poller: Option<&std::sync::Arc<Poller>>) -> PyResult<()> {
    let py = core.py();
    let inner = core.get();
    let _active = enter_active_core(core);
    inner.drain_cross(py);
    if inner.has_pending_writes.load(Ordering::Relaxed) {
        tcp::write::flush_pending(py, inner)?;
    }
    let stopping = inner.stopping.load(Ordering::Relaxed);
    let (owned_poller, mut events, timeout, trash) = inner.local.with(py, |state| -> PyResult<_> {
        let owned = if cached_poller.is_some() {
            if state.poller.is_none() {
                return Err(closed());
            }
            None
        } else {
            Some(state.poller.clone().ok_or_else(closed)?)
        };
        let poller = cached_poller.or(owned.as_ref()).expect("checked");
        let timeout = prepare(py, inner, state, stopping);
        let trash = (!state.trash.is_empty()).then(|| std::mem::take(&mut state.trash));
        state.fds.flush(poller);
        let mut evs = std::mem::take(&mut state.events.0);
        if evs.capacity() < super::EVENTS_INIT {
            evs.reserve(super::EVENTS_INIT - evs.len());
        }
        Ok((owned, evs, timeout, trash))
    })?;
    let poller = cached_poller.or(owned_poller.as_ref()).expect("checked");
    let had_trash = if let Some(trash) = trash {
        drain_trash(py, trash);
        true
    } else {
        false
    };
    let waited = wait(py, inner, poller, &mut events, timeout, had_trash);
    let n_events = events.len();
    let todo = match waited {
        Ok(()) => collect(py, inner, poller, &events),
        Err(_) => 0,
    };
    if n_events == events.capacity() && events.capacity() < super::EVENTS {
        let next = (events.capacity() * 2).min(super::EVENTS);
        events.reserve(next - events.len());
    }
    events.clear();
    let (stale, trash) = inner.local.with(py, |state| {
        state.events.0 = events;
        let stale = (!state.stale.is_empty()).then(|| std::mem::take(&mut state.stale));
        let trash = (!state.trash.is_empty()).then(|| std::mem::take(&mut state.trash));
        (stale, trash)
    });
    if let Some(trash) = trash {
        drain_trash(py, trash);
    }
    if let Some(stale) = stale {
        flush_stale(py, stale)?;
    }
    waited?;
    let debug = inner.debug.load(Ordering::Relaxed);
    for _ in 0..todo {
        let Some(item) = inner.local.with(py, |state| state.ready.pop_front()) else {
            break;
        };
        match item {
            Ready::TransportRead(transport) => {
                let res = tcp::read::ready(transport.bind(py));
                drop_py(py, transport);
                res?;
            }
            Ready::TransportWrite(transport) => {
                let res = tcp::write::ready(transport.bind(py));
                drop_py(py, transport);
                res?;
            }
            Ready::ServerDrain(server, handle) => drain_server(core, server, handle)?,
            Ready::ModuleDrain(handle) => drain_module(core, handle)?,
            Ready::Callback(handle) => run_callback(core, handle, debug)?,
        }
    }
    if inner.has_pending_writes.load(Ordering::Relaxed) {
        tcp::write::flush_pending(py, inner)?;
    }
    inner.local.with(py, |state| {
        if state.fds.needs_reclaim()
            || (state.ready.is_empty() && state.ready.capacity() > 1024)
            || state.pending_writes.capacity() > 256
            || state.events.0.capacity() > super::EVENTS_INIT * 2
        {
            reclaim_local(state);
        }
    });
    Ok(())
}

pub(super) fn run_once(core: &Bound<'_, LoopCore>) -> PyResult<()> {
    core.get().owner.store(current_tid(), Ordering::Relaxed);
    run_once_inner(core, None)
}

pub(super) fn run_forever(core: &Bound<'_, LoopCore>) -> PyResult<()> {
    let py = core.py();
    let inner = core.get();
    inner.owner.store(current_tid(), Ordering::Relaxed);
    core.call_method0(intern!(py, "_run_forever_setup"))?;
    struct Cleanup<'a, 'py>(&'a Bound<'py, LoopCore>);
    impl Drop for Cleanup<'_, '_> {
        fn drop(&mut self) {
            let py = self.0.py();
            if let Err(error) = self.0.call_method0(intern!(py, "_run_forever_cleanup")) {
                error.write_unraisable(py, Some(self.0.as_any()));
            }
        }
    }
    let cleanup = Cleanup(core);
    let poller = inner.local.with(py, |state| state.poller.clone()).ok_or_else(closed)?;
    loop {
        run_once_inner(core, Some(&poller))?;
        if inner.stopping.load(Ordering::Relaxed) {
            break;
        }
    }
    std::mem::forget(cleanup);
    core.call_method0(intern!(py, "_run_forever_cleanup"))?;
    Ok(())
}
