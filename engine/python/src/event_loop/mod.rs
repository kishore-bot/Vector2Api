//! `vector2Loop`, the event loop of the engine (`[server] loop`), for Linux, Windows and macOS.
//!
//! Runs `run_forever` and `_run_once` natively in Rust with lock-free local
//! scheduling, pooled handles, direct transport dispatch, and per-turn `writev`
//! coalescing. Cold parts stay on `asyncio.SelectorEventLoop`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyTuple, PyType};

#[macro_use]
mod args;
mod attrs;
mod fds;
mod gil;
mod handle;
mod os;
mod run;
mod run_cb;
mod schedule;
mod tcp;
mod timers;

use gil::GilCell;
use handle::Handle;
use tcp::TcpTransport;

/// Events taken from the kernel in one poll wait (peak cap).
const EVENTS: usize = 1024;
/// Initial events capacity before growing under heavy concurrent readiness.
const EVENTS_INIT: usize = 128;
/// Maximum recycled `LoopHandle` instances kept in the local pool.
const HANDLE_POOL_CAP: usize = 256;

thread_local! {
    /// Active `LoopCore` pointer on the current OS thread only while inside `run_once_inner`.
    static ACTIVE_CORE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
pub(super) fn current_core_ptr() -> usize {
    ACTIVE_CORE.with(std::cell::Cell::get)
}

#[inline]
pub(super) fn swap_core_ptr(ptr: usize) -> usize {
    ACTIVE_CORE.with(|cell| cell.replace(ptr))
}

/// Heap-allocated cross-thread state so 64-byte cache-line alignment is honored
/// independently of CPython's 16-byte `PyObject_Malloc` alignment.
#[repr(align(64))]
#[derive(Default)]
struct CachePadded<T>(T);

struct CrossState {
    ready: CachePadded<Mutex<VecDeque<Py<PyAny>>>>,
    poller: Mutex<Option<Arc<os::Poller>>>,
    has_cross: CachePadded<AtomicBool>,
    parked: CachePadded<AtomicBool>,
}

#[inline]
pub(super) fn current_tid() -> usize {
    os::thread_id()
}

/// One item in the local ready queue.
enum Ready {
    Callback(Py<PyAny>),
    TransportRead(Py<TcpTransport>),
    TransportWrite(Py<TcpTransport>),
    ServerDrain(Box<(Py<crate::host::Server>, Py<PyAny>)>),
    ModuleDrain(Py<PyAny>),
}

/// The buffer for the events of one wait.
#[derive(Default)]
struct Events(Vec<os::Event>);

// SAFETY: OS event payloads carry only our encoded fd+generation.
unsafe impl Send for Events {}

#[derive(Default)]
struct LocalState {
    ready: VecDeque<Ready>,
    timers: timers::Timers,
    fds: fds::Fds,
    events: Events,
    pending_writes: Vec<Py<TcpTransport>>,
    handle_pool: Vec<Py<Handle>>,
    trash: Vec<Py<PyAny>>,
    stale: Vec<fds::Watcher>,
    buffer: Vec<u8>,
    small_reads: u8,
    thread_id: Option<Py<PyAny>>,
    attrs: attrs::Attrs,
    poller: Option<Arc<os::Poller>>,
    readers: tcp::stream_cache::ReaderTable,
}

#[pyclass(subclass, frozen, module = "vector2._engine")]
pub(crate) struct LoopCore {
    local: GilCell<LocalState>,
    cross: Box<CrossState>,
    owner: AtomicUsize,
    in_wait: AtomicBool,
    running: AtomicBool,
    debug: AtomicBool,
    closed: AtomicBool,
    stopping: AtomicBool,
    has_pending_writes: AtomicBool,
    /// Cancelled timers that are still in the heap.
    cancelled: Arc<AtomicUsize>,
}

impl LoopCore {
    pub(super) fn wake(&self) {
        if self.cross.parked.0.swap(false, Ordering::SeqCst)
            && let Some(poller) = &*handle::lock(&self.cross.poller)
        {
            poller.wake();
        }
    }

    pub(super) fn push_cross(&self, handle: Py<PyAny>) {
        handle::lock(&self.cross.ready.0).push_back(handle);
        self.cross.has_cross.0.store(true, Ordering::SeqCst);
        self.wake();
    }

    pub(super) fn drain_cross(&self, py: Python<'_>) {
        if !self.cross.has_cross.0.load(Ordering::Acquire) {
            return;
        }
        self.cross.has_cross.0.store(false, Ordering::SeqCst);
        let mut drained = {
            let mut cross = handle::lock(&self.cross.ready.0);
            if cross.is_empty() {
                if cross.capacity() > 512 {
                    cross.shrink_to(128);
                }
                return;
            }
            let taken = std::mem::take(&mut *cross);
            if cross.capacity() > 512 {
                cross.shrink_to(128);
            }
            taken
        };
        self.local.with(py, |state| {
            for handle in drained.drain(..) {
                state.ready.push_back(Ready::Callback(handle));
            }
        });
    }

    #[inline]
    pub(super) fn is_loop_thread(&self) -> bool {
        !self.in_wait.load(Ordering::Relaxed) && current_tid() == self.owner.load(Ordering::Relaxed)
    }
}

#[pymethods]
impl LoopCore {
    #[new]
    fn new() -> PyResult<Self> {
        let poller = Arc::new(os::Poller::new()?);
        let state = LocalState { poller: Some(Arc::clone(&poller)), ..LocalState::default() };
        Ok(Self {
            local: GilCell::new(state),
            cross: Box::new(CrossState {
                ready: CachePadded(Mutex::default()),
                poller: Mutex::new(Some(poller)),
                has_cross: CachePadded(AtomicBool::new(false)),
                parked: CachePadded(AtomicBool::new(false)),
            }),
            owner: AtomicUsize::new(current_tid()),
            in_wait: AtomicBool::new(false),
            running: AtomicBool::new(false),
            debug: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            has_pending_writes: AtomicBool::new(false),
            cancelled: Arc::default(),
        })
    }

    fn time(&self) -> f64 {
        schedule::now()
    }

    #[getter(_stopping)]
    fn get_stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    #[setter(_stopping)]
    fn set_stopping(&self, value: bool) {
        self.stopping.store(value, Ordering::Relaxed);
    }

    #[getter(_closed)]
    fn get_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    #[setter(_closed)]
    fn set_closed(&self, value: bool) {
        self.closed.store(value, Ordering::Release);
    }

    #[getter(_thread_id)]
    fn get_thread_id(&self, py: Python<'_>) -> Py<PyAny> {
        self.local.with(py, |state| {
            state.thread_id.as_ref().map_or_else(|| py.None(), |id| id.clone_ref(py))
        })
    }

    #[setter(_thread_id)]
    fn set_thread_id(&self, py: Python<'_>, value: Py<PyAny>) {
        let is_running = !value.is_none(py);
        self.running.store(is_running, Ordering::Release);
        let old = self.local.with(py, |state| {
            let next = is_running.then_some(value);
            std::mem::replace(&mut state.thread_id, next)
        });
        if let Some(old) = old {
            gil::drop_py(py, old);
        }
    }

    /// `asyncio.Future(loop=self)`, without the Python frame of asyncio's method.
    pub(in crate::event_loop) fn create_future(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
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

    fn run_forever(slf: &Bound<'_, Self>) -> PyResult<()> {
        run::run_forever(slf)
    }

    fn _run_once(slf: &Bound<'_, Self>) -> PyResult<()> {
        run::run_once(slf)
    }

    fn _remove_reader(&self, fd: &Bound<'_, PyAny>) -> PyResult<bool> {
        schedule::remove(self, fd, os::READ)
    }

    fn _remove_writer(&self, fd: &Bound<'_, PyAny>) -> PyResult<bool> {
        schedule::remove(self, fd, os::WRITE)
    }

    /// A handle of asyncio, in debug mode and for signals.
    fn _push(&self, py: Python<'_>, handle: Py<PyAny>) {
        if self.is_loop_thread() {
            self.local.with(py, |state| state.ready.push_back(Ready::Callback(handle)));
        } else {
            self.push_cross(handle);
        }
    }

    fn _push_timer(&self, py: Python<'_>, when: f64, handle: Py<PyAny>) {
        self.local.with(py, |state| state.timers.push(when, handle));
    }

    /// A `TimerHandle` of asyncio, which debug mode uses, was cancelled.
    fn _timer_handle_cancelled(&self, _handle: &Bound<'_, PyAny>) {
        self.cancelled.fetch_add(1, Ordering::Relaxed);
    }

    /// Timers in the heap, the cancelled ones too.
    fn _timer_count(&self, py: Python<'_>) -> usize {
        self.local.with(py, |state| state.timers.len())
    }

    fn _write_to_self(&self) {
        self.wake();
    }

    fn _ready_count(&self, py: Python<'_>) -> usize {
        let local_len = self.local.with(py, |state| state.ready.len());
        if self.cross.has_cross.0.load(Ordering::Relaxed) {
            local_len + handle::lock(&self.cross.ready.0).len()
        } else {
            local_len
        }
    }

    fn _set_debug_flag(&self, debug: bool) {
        self.debug.store(debug, Ordering::Relaxed);
    }

    /// What is watched: 1 to read, 2 to write, as `selectors`.
    fn _interest(&self, py: Python<'_>, fd: i32) -> u32 {
        self.local.with(py, |state| state.fds.interest(fd))
    }

    fn _close_core(&self, py: Python<'_>) {
        self.closed.store(true, Ordering::Release);
        *handle::lock(&self.cross.poller) = None;
        let cross = std::mem::take(&mut *handle::lock(&self.cross.ready.0));
        let mut held = self.local.with(py, |state| {
            let attrs = std::mem::take(&mut state.attrs);
            std::mem::replace(state, LocalState { attrs, ..LocalState::default() })
        });
        let readers = std::mem::take(&mut held.readers);
        readers.dispose(py);
        drop(cross);
        drop(held);
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        if let Ok(cross) = self.cross.ready.0.try_lock() {
            for handle in &*cross {
                visit.call(handle)?;
            }
        }
        self.local
            .traverse(|state| {
                for item in &state.ready {
                    match item {
                        Ready::Callback(handle) | Ready::ModuleDrain(handle) => visit.call(handle)?,
                        Ready::TransportRead(transport) | Ready::TransportWrite(transport) => visit.call(transport)?,
                        Ready::ServerDrain(pair) => {
                            visit.call(&pair.0)?;
                            visit.call(&pair.1)?;
                        }
                    }
                }
                for timer in state.timers.iter() {
                    visit.call(&timer.handle)?;
                }
                for transport in &state.pending_writes {
                    visit.call(transport)?;
                }
                for slot in state.fds.iter() {
                    slot.visit(&visit)?;
                }
                state.readers.traverse(&visit)?;
                visit.call(&state.thread_id)?;
                attrs::visit(&state.attrs, &visit)?;
                Ok(())
            })
            .unwrap_or(Ok(()))
    }

    fn __clear__(&self, py: Python<'_>) {
        self.closed.store(true, Ordering::Release);
        *handle::lock(&self.cross.poller) = None;
        let cross = std::mem::take(&mut *handle::lock(&self.cross.ready.0));
        let mut held = self.local.with(py, std::mem::take);
        let readers = std::mem::take(&mut held.readers);
        readers.dispose(py);
        drop(cross);
        drop(held);
    }
}

unsafe extern "C" fn raw_get_debug(slf: *mut ffi::PyObject, _args: *mut ffi::PyObject) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL for `METH_NOARGS` methods on `LoopCore`.
    let py = unsafe { Python::assume_attached() };
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    let flag = core.get().debug.load(Ordering::Relaxed);
    unsafe {
        let obj = if flag { ffi::Py_True() } else { ffi::Py_False() };
        ffi::Py_NewRef(obj)
    }
}

unsafe extern "C" fn raw_is_running(slf: *mut ffi::PyObject, _args: *mut ffi::PyObject) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL for `METH_NOARGS` methods on `LoopCore`.
    let py = unsafe { Python::assume_attached() };
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    let flag = core.get().running.load(Ordering::Relaxed);
    unsafe {
        let obj = if flag { ffi::Py_True() } else { ffi::Py_False() };
        ffi::Py_NewRef(obj)
    }
}

unsafe extern "C" fn raw_is_closed(slf: *mut ffi::PyObject, _args: *mut ffi::PyObject) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL for `METH_NOARGS` methods on `LoopCore`.
    let py = unsafe { Python::assume_attached() };
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    let flag = core.get().closed.load(Ordering::Relaxed);
    unsafe {
        let obj = if flag { ffi::Py_True() } else { ffi::Py_False() };
        ffi::Py_NewRef(obj)
    }
}

unsafe extern "C" fn raw_stop(slf: *mut ffi::PyObject, _args: *mut ffi::PyObject) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL for `METH_NOARGS` methods on `LoopCore`.
    let py = unsafe { Python::assume_attached() };
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    core.get().stopping.store(true, Ordering::Relaxed);
    unsafe { ffi::Py_NewRef(ffi::Py_None()) }
}

unsafe extern "C" fn raw_create_future(slf: *mut ffi::PyObject, _args: *mut ffi::PyObject) -> *mut ffi::PyObject {
    // SAFETY: CPython holds the GIL for `METH_NOARGS` methods on `LoopCore`.
    let py = unsafe { Python::assume_attached() };
    let core = unsafe { Bound::from_borrowed_ptr(py, slf).cast_into_unchecked::<LoopCore>() };
    match LoopCore::create_future(&core) {
        Ok(fut) => fut.into_ptr(),
        Err(err) => {
            err.restore(py);
            std::ptr::null_mut()
        }
    }
}

fn add_noargs(on: &Bound<'_, PyType>, name: &'static std::ffi::CStr, func: ffi::PyCFunction) -> PyResult<()> {
    let def = Box::leak(Box::new(ffi::PyMethodDef {
        ml_name: name.as_ptr(),
        ml_meth: ffi::PyMethodDefPointer { PyCFunction: func },
        ml_flags: ffi::METH_NOARGS,
        ml_doc: std::ptr::null(),
    }));
    let descr = unsafe { Bound::from_owned_ptr_or_err(on.py(), ffi::PyDescr_NewMethod(on.as_type_ptr(), def)) }?;
    on.setattr(name.to_str().unwrap_or_default(), descr)?;
    Ok(())
}

pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<LoopCore>()?;
    module.add_class::<Handle>()?;
    module.add_class::<TcpTransport>()?;
    module.add_class::<tcp::stream_fast::StreamReadOp>()?;
    let stream_op: Bound<'_, PyType> = module.py().get_type::<tcp::stream_fast::StreamReadOp>();
    let op_ty = stream_op.as_type_ptr();
    // SAFETY: `StreamReadOp` defines `__await__`, so CPython allocated `tp_as_async`.
    unsafe {
        if !(*op_ty).tp_as_async.is_null() {
            (*(*op_ty).tp_as_async).am_send = Some(tcp::stream_fast::am_send);
            ffi::PyType_Modified(op_ty);
        }
    }
    module.add_function(wrap_pyfunction!(tcp::stream_fast::fast_readline, module)?)?;
    module.add_function(wrap_pyfunction!(tcp::stream_fast::fast_readuntil, module)?)?;
    module.add_function(wrap_pyfunction!(tcp::stream_fast::fast_read, module)?)?;
    module.add_function(wrap_pyfunction!(tcp::stream_fast::fast_readexactly, module)?)?;
    let core: Bound<'_, PyType> = module.py().get_type::<LoopCore>();
    attrs::register(&core)?;
    add_noargs(&core, c"get_debug", raw_get_debug)?;
    add_noargs(&core, c"is_running", raw_is_running)?;
    add_noargs(&core, c"is_closed", raw_is_closed)?;
    add_noargs(&core, c"stop", raw_stop)?;
    add_noargs(&core, c"create_future", raw_create_future)?;
    let call_soon_def = Box::leak(Box::new(ffi::PyMethodDef {
        ml_name: c"call_soon".as_ptr(),
        ml_meth: ffi::PyMethodDefPointer { PyCFunctionFastWithKeywords: args::enter_call_soon },
        ml_flags: ffi::METH_FASTCALL | ffi::METH_KEYWORDS,
        ml_doc: std::ptr::null(),
    }));
    // SAFETY: `core` and `call_soon_def` live for the process lifetime.
    let descr = unsafe { Bound::from_owned_ptr_or_err(module.py(), ffi::PyDescr_NewMethod(core.as_type_ptr(), call_soon_def)) }?;
    core.setattr("call_soon", descr)?;
    method!(core, "call_soon_threadsafe", ["callback"], schedule::call_soon_threadsafe);
    method!(core, "call_later", ["delay", "callback"], schedule::call_later);
    method!(core, "call_at", ["when", "callback"], schedule::call_at);
    method!(core, "_add_reader", ["fd", "callback"], schedule::add_reader);
    method!(core, "_add_writer", ["fd", "callback"], schedule::add_writer);
    Ok(())
}
