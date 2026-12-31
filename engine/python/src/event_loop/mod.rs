//! vector2Loop, our own asyncio event loop for Linux, chosen with
//! `VECTOR_LOOP=vector2loop`.
//!
//! `vector2._event_loop.Vector2Loop` is this `LoopCore` before asyncio's selector
//! loop: what runs often is here, the cold parts stay Python's own.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Mutex};

use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyTuple, PyType};
use rustix::event::epoll;

#[macro_use]
mod args;
mod fds;
mod handle;
mod poll;
mod run;
mod schedule;
mod tcp;
mod timers;

use handle::lock;

/// Events taken from the kernel in one wait.
const EVENTS: usize = 1024;

/// The buffer for the events of one wait.
#[derive(Default)]
struct Events(Vec<epoll::Event>);

// SAFETY: the pointer in an event is a number that we put there ourselves.
unsafe impl Send for Events {}

#[derive(Default)]
struct State {
    /// Handles of this loop, or of asyncio.
    ready: VecDeque<Py<PyAny>>,
    timers: timers::Timers,
    fds: fds::Fds,
    events: Events,
    /// None once the loop is closed.
    poller: Option<Arc<poll::Poller>>,
}

#[pyclass(subclass, frozen, module = "vector2._engine")]
pub(crate) struct LoopCore {
    state: Mutex<State>,
    /// What one `recv` of a transport fills.
    buffer: Mutex<Vec<u8>>,
    /// True while the loop sleeps or is about to.
    parked: AtomicBool,
    debug: AtomicBool,
    closed: AtomicBool,
    /// Cancelled timers that are still in the heap.
    cancelled: Arc<AtomicUsize>,
}

impl LoopCore {
    fn wake(&self) {
        fence(Ordering::SeqCst);
        if self.parked.swap(false, Ordering::SeqCst)
            && let Some(poller) = &lock(&self.state).poller
        {
            poller.wake();
        }
    }
}

#[pymethods]
impl LoopCore {
    #[new]
    fn new() -> PyResult<Self> {
        let state = State { poller: Some(Arc::new(poll::Poller::new()?)), events: Events(Vec::with_capacity(EVENTS)), ..State::default() };
        Ok(Self {
            state: Mutex::new(state),
            buffer: Mutex::default(),
            parked: AtomicBool::new(false),
            debug: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            cancelled: Arc::default(),
        })
    }

    fn time(&self) -> f64 {
        schedule::now()
    }

    /// The C `Future` asks this of its loop each time one is made.
    fn get_debug(&self) -> bool {
        self.debug.load(Ordering::Relaxed)
    }

    /// `asyncio.Future(loop=self)`, without the Python frame of asyncio's method.
    fn create_future(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        static FUTURE: PyOnceLock<(Py<PyAny>, Py<PyTuple>)> = PyOnceLock::new();
        let py = slf.py();
        let (future, named) = FUTURE.get_or_try_init(py, || -> PyResult<_> {
            let future = py.import("asyncio")?.getattr("Future")?.unbind();
            Ok((future, PyTuple::new(py, ["loop"])?.unbind()))
        })?;
        let args = [slf.as_ptr()];
        // SAFETY: one keyword value, named by `named`, and no positional argument.
        let made = unsafe { ffi::PyObject_Vectorcall(future.as_ptr(), args.as_ptr().cast_mut(), 0, named.as_ptr()) };
        unsafe { Bound::from_owned_ptr_or_err(py, made) }.map(Bound::unbind)
    }

    fn _run_once(slf: &Bound<'_, Self>) -> PyResult<()> {
        run::run_once(slf)
    }

    fn _remove_reader(&self, fd: &Bound<'_, PyAny>) -> PyResult<bool> {
        schedule::remove(self, fd, poll::READ)
    }

    fn _remove_writer(&self, fd: &Bound<'_, PyAny>) -> PyResult<bool> {
        schedule::remove(self, fd, poll::WRITE)
    }

    /// A handle of asyncio, in debug mode and for signals.
    fn _push(&self, handle: Py<PyAny>) {
        lock(&self.state).ready.push_back(handle);
        self.wake();
    }

    fn _push_timer(&self, when: f64, handle: Py<PyAny>) {
        lock(&self.state).timers.push(when, handle);
    }

    /// A `TimerHandle` of asyncio, which debug mode uses, was cancelled.
    fn _timer_handle_cancelled(&self, _handle: &Bound<'_, PyAny>) {
        self.cancelled.fetch_add(1, Ordering::Relaxed);
    }

    /// Timers in the heap, the cancelled ones too.
    fn _timer_count(&self) -> usize {
        lock(&self.state).timers.len()
    }

    fn _write_to_self(&self) {
        self.wake();
    }

    fn _ready_count(&self) -> usize {
        lock(&self.state).ready.len()
    }

    fn _set_debug_flag(&self, debug: bool) {
        self.debug.store(debug, Ordering::Relaxed);
    }

    /// What is watched: 1 to read, 2 to write, as `selectors`.
    fn _interest(&self, fd: i32) -> u32 {
        lock(&self.state).fds.interest(fd)
    }

    fn _close_core(&self) {
        self.closed.store(true, Ordering::Release);
        let held = std::mem::take(&mut *lock(&self.state));
        drop(held);
        drop(std::mem::take(&mut *lock(&self.buffer)));
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        let Ok(state) = self.state.try_lock() else {
            return Ok(());
        };
        for handle in &state.ready {
            visit.call(handle)?;
        }
        for timer in state.timers.iter() {
            visit.call(&timer.handle)?;
        }
        for slot in state.fds.iter() {
            visit.call(&slot.reader)?;
            visit.call(&slot.writer)?;
            visit.call(&slot.source)?;
        }
        Ok(())
    }

    fn __clear__(&self) {
        let held = {
            let mut state = lock(&self.state);
            let poller = state.poller.clone();
            std::mem::replace(&mut *state, State { poller, ..State::default() })
        };
        drop(held);
    }
}

pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<LoopCore>()?;
    module.add_class::<handle::Handle>()?;
    module.add_class::<tcp::TcpTransport>()?;
    let core: Bound<'_, PyType> = module.py().get_type::<LoopCore>();
    method!(core, "call_soon", ["callback"], schedule::call_soon);
    method!(core, "call_soon_threadsafe", ["callback"], schedule::call_soon_threadsafe);
    method!(core, "call_later", ["delay", "callback"], schedule::call_later);
    method!(core, "call_at", ["when", "callback"], schedule::call_at);
    method!(core, "_add_reader", ["fd", "callback"], schedule::add_reader);
    method!(core, "_add_writer", ["fd", "callback"], schedule::add_writer);
    Ok(())
}
