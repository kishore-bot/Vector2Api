//! Native `run_forever` and `_run_once` loop execution in Rust.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use pyo3::intern;
use pyo3::prelude::*;

use super::fds::Watcher;
use super::gil::drop_py;
use super::handle::Handle;
use super::os::{Event, Poller, READ, WRITE};
use super::run_cb::{
    PendingWatch, PrepareSlow, collect_slow, drain_module, drain_server, drain_trash, flush_stale,
    native_cancelled, prepare_slow, run_callback, timer_timeout,
};
use super::schedule::{closed, now};
use super::{LocalState, LoopCore, Ready, current_tid, swap_core_ptr, tcp};

struct ActiveCoreGuard(usize);

impl Drop for ActiveCoreGuard {
    #[inline]
    fn drop(&mut self) {
        swap_core_ptr(self.0);
    }
}

#[inline]
fn enter_active_core(core: &Bound<'_, LoopCore>) -> ActiveCoreGuard {
    let prev = swap_core_ptr(core.as_ptr() as usize);
    ActiveCoreGuard(prev)
}

const CLOCK_RESOLUTION: f64 = 1e-9;
const COMPACT_FROM: usize = 100;

enum SetupOut {
    Ready {
        owned: Option<Arc<Poller>>,
        events: Vec<Event>,
        timeout: Option<f64>,
        trash: Option<Vec<Py<PyAny>>>,
    },
    Slow(PrepareSlow),
}

fn prepare_fast(py: Python<'_>, core: &LoopCore, state: &mut LocalState, stopping: bool) -> Result<Option<f64>, PrepareSlow> {
    let cancelled = core.cancelled.load(Ordering::Relaxed);
    if state.timers.len() > COMPACT_FROM && cancelled > state.timers.len() / 2 {
        let mut non_native = Vec::new();
        for timer in state.timers.iter() {
            if native_cancelled(py, &timer.handle).is_none() {
                non_native.push(timer.handle.clone_ref(py));
            }
        }
        if !non_native.is_empty() {
            return Err(PrepareSlow::Compact(non_native));
        }
        state.timers.compact(|handle| native_cancelled(py, handle).unwrap_or(false), &mut state.trash);
        core.cancelled.store(0, Ordering::Relaxed);
    } else {
        while let Some(timer) = state.timers.first() {
            match native_cancelled(py, &timer.handle) {
                Some(true) => {
                    state.trash.extend(state.timers.pop().map(|popped| popped.handle));
                    let _ = core.cancelled.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| count.checked_sub(1));
                }
                Some(false) => break,
                None => return Err(PrepareSlow::Head(timer.handle.clone_ref(py))),
            }
        }
    }
    Ok(timer_timeout(state, stopping))
}

fn wait(
    py: Python<'_>,
    core: &LoopCore,
    poller: &Poller,
    events: &mut Vec<Event>,
    mut timeout: Option<f64>,
    recheck_local: bool,
) -> PyResult<bool> {
    let mut parked = false;
    if timeout != Some(0.0) {
        core.cross.parked.0.store(true, Ordering::SeqCst);
        let ready_now = core.cross.has_cross.0.load(Ordering::SeqCst)
            || (recheck_local && core.local.with(py, |state| !state.ready.is_empty()));
        if ready_now {
            core.cross.parked.0.store(false, Ordering::Relaxed);
            timeout = Some(0.0);
        } else {
            parked = true;
        }
    }
    let waited = if !parked {
        poller.wait(events, timeout)
    } else {
        core.in_wait.store(true, Ordering::Relaxed);
        // SAFETY: `local` is never touched while `in_wait` is true and GIL is released.
        let thread = unsafe { pyo3::ffi::PyEval_SaveThread() };
        let waited = poller.wait(events, timeout);
        unsafe { pyo3::ffi::PyEval_RestoreThread(thread) };
        core.in_wait.store(false, Ordering::Relaxed);
        waited
    };
    if parked {
        core.cross.parked.0.store(false, Ordering::SeqCst);
    }
    match waited {
        Err(error) if error.kind() != std::io::ErrorKind::Interrupted => Err(error.into()),
        _ => py.check_signals().map(|()| parked),
    }
}

fn collect(py: Python<'_>, core: &LoopCore, poller: &Poller, events: &[Event], did_block: bool) -> usize {
    if did_block {
        core.drain_cross(py);
    }
    let (todo, pending) = core.local.with(py, |state| {
        let fds = &mut state.fds;
        let ready = &mut state.ready;
        let stale = &mut state.stale;
        let trash = &mut state.trash;
        let mut pending = Vec::new();
        for event in events {
            let Some((fd, generation, happened)) = poller.read(event) else {
                continue;
            };
            for side in [READ, WRITE] {
                if happened & side == 0 {
                    continue;
                }
                let Some(slot) = fds.current(fd, generation) else {
                    break;
                };
                let Some(watcher) = (if side == READ { &slot.reader } else { &slot.writer }).as_ref() else {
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
                    Watcher::Callback(handle) => match native_cancelled(py, handle) {
                        Some(true) => {
                            let (old, source) = fds.unwatch(poller, fd, side);
                            stale.extend(old);
                            trash.extend(source);
                        }
                        Some(false) => ready.push_back(Ready::Callback(handle.clone_ref(py))),
                        None => pending.push(PendingWatch::Callback(fd, generation, side, handle.clone_ref(py))),
                    },
                    Watcher::ServerDrain(pair) => match native_cancelled(py, &pair.1) {
                        Some(true) => {
                            let (old, source) = fds.unwatch(poller, fd, side);
                            stale.extend(old);
                            trash.extend(source);
                        }
                        Some(false) => ready.push_back(Ready::ServerDrain(Box::new((pair.0.clone_ref(py), pair.1.clone_ref(py))))),
                        None => pending.push(PendingWatch::ServerDrain(fd, generation, side, pair.0.clone_ref(py), pair.1.clone_ref(py))),
                    },
                    Watcher::ModuleDrain(handle) => match native_cancelled(py, handle) {
                        Some(true) => {
                            let (old, source) = fds.unwatch(poller, fd, side);
                            stale.extend(old);
                            trash.extend(source);
                        }
                        Some(false) => ready.push_back(Ready::ModuleDrain(handle.clone_ref(py))),
                        None => pending.push(PendingWatch::ModuleDrain(fd, generation, side, handle.clone_ref(py))),
                    },
                }
            }
        }
        if state.timers.first().is_some() {
            let end = now() + CLOCK_RESOLUTION;
            while state.timers.first().is_some_and(|timer| timer.when < end) {
                if let Some(timer) = state.timers.pop() {
                    if let Ok(handle) = timer.handle.bind(py).cast_exact::<Handle>() {
                        handle.get().unscheduled();
                        if handle.get().is_cancelled() {
                            trash.push(timer.handle);
                            let _ = core.cancelled.try_update(Ordering::Relaxed, Ordering::Relaxed, |count| count.checked_sub(1));
                            continue;
                        }
                    }
                    ready.push_back(Ready::Callback(timer.handle));
                }
            }
        }
        (ready.len(), pending)
    });
    if pending.is_empty() { todo } else { collect_slow(py, core, poller, pending) }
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
    if ecap > super::EVENTS_INIT * 4 && state.ready.is_empty() {
        state.events.0.shrink_to(super::EVENTS_INIT * 2);
    }
}

type TurnSetup = (Option<Arc<Poller>>, Vec<Event>, Option<Vec<Py<PyAny>>>);

fn take_setup(state: &mut LocalState, cached_poller: Option<&Arc<Poller>>) -> PyResult<TurnSetup> {
    let owned = if cached_poller.is_some() {
        if state.poller.is_none() {
            return Err(closed());
        }
        None
    } else {
        Some(state.poller.clone().ok_or_else(closed)?)
    };
    let poller = cached_poller.or(owned.as_ref()).expect("checked");
    let trash = (!state.trash.is_empty()).then(|| std::mem::take(&mut state.trash));
    state.fds.flush(poller);
    let mut events = std::mem::take(&mut state.events.0);
    if events.capacity() < super::EVENTS_INIT {
        events.reserve(super::EVENTS_INIT - events.len());
    }
    Ok((owned, events, trash))
}

fn run_once_inner(core: &Bound<'_, LoopCore>, cached_poller: Option<&Arc<Poller>>) -> PyResult<()> {
    let py = core.py();
    let inner = core.get();
    let _active = enter_active_core(core);
    inner.drain_cross(py);
    if inner.has_pending_writes.load(Ordering::Relaxed) {
        tcp::write::flush_pending(py, inner)?;
    }
    let stopping = inner.stopping.load(Ordering::Relaxed);
    let setup = inner.local.with(py, |state| -> PyResult<SetupOut> {
        match prepare_fast(py, inner, state, stopping) {
            Ok(timeout) => {
                let (owned, events, trash) = take_setup(state, cached_poller)?;
                Ok(SetupOut::Ready { owned, events, timeout, trash })
            }
            Err(slow) => Ok(SetupOut::Slow(slow)),
        }
    })?;
    let (owned_poller, mut events, timeout, mut pre_trash, did_slow) = match setup {
        SetupOut::Ready { owned, events, timeout, trash } => (owned, events, timeout, trash, false),
        SetupOut::Slow(slow) => {
            let timeout = prepare_slow(py, inner, stopping, slow);
            let (owned, events, trash) = inner.local.with(py, |state| take_setup(state, cached_poller))?;
            (owned, events, timeout, trash, true)
        }
    };
    let poller = cached_poller.or(owned_poller.as_ref()).expect("checked");
    let had_trash = if let Some(trash) = pre_trash.as_mut() {
        drain_trash(py, trash);
        true
    } else {
        false
    };
    events.clear();
    let waited = wait(py, inner, poller, &mut events, timeout, had_trash || did_slow);
    let n_events = events.len();
    let todo = match waited {
        Ok(did_block) => collect(py, inner, poller, &events, did_block),
        Err(_) => 0,
    };
    if n_events == events.capacity() && events.capacity() < super::EVENTS {
        let next = (events.capacity() * 2).min(super::EVENTS);
        events.reserve(next - events.len());
    }
    events.clear();
    let (mut stale, mut post_trash) = inner.local.with(py, |state| {
        state.events.0 = events;
        let stale = (!state.stale.is_empty()).then(|| std::mem::take(&mut state.stale));
        let post_trash = (!state.trash.is_empty()).then(|| std::mem::take(&mut state.trash));
        if let Some(buf) = pre_trash.take()
            && state.trash.is_empty()
        {
            state.trash = buf;
        }
        (stale, post_trash)
    });
    if let Some(trash) = post_trash.as_mut() {
        drain_trash(py, trash);
    }
    let stale_res = stale.as_mut().map_or(Ok(()), |buf| flush_stale(py, buf));
    if post_trash.is_some() || stale.is_some() {
        inner.local.with(py, |state| {
            if let Some(buf) = post_trash
                && state.trash.is_empty()
                && state.trash.capacity() < buf.capacity()
            {
                state.trash = buf;
            }
            if let Some(buf) = stale
                && state.stale.is_empty()
                && state.stale.capacity() < buf.capacity()
            {
                state.stale = buf;
            }
        });
    }
    stale_res?;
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
            Ready::ServerDrain(pair) => drain_server(core, pair.0, pair.1)?,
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
            || (state.pending_writes.is_empty() && state.pending_writes.capacity() > 256)
            || (state.trash.is_empty() && state.trash.capacity() > 256)
            || (state.stale.is_empty() && state.stale.capacity() > 64)
            || (state.events.0.capacity() > super::EVENTS_INIT * 4 && state.ready.is_empty())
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
