//! What `call_soon` and the others give back: the callback, its arguments and
//! its context. It is `asyncio.Handle` and `asyncio.TimerHandle` in one.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pyo3::exceptions::PyAttributeError;
use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::types::PyTuple;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// No tuple for none or one argument.
pub(super) enum Args {
    None,
    One(Py<PyAny>),
    Many(Py<PyTuple>),
}

impl Args {
    fn clone_ref(&self, py: Python<'_>) -> Self {
        match self {
            Self::None => Self::None,
            Self::One(one) => Self::One(one.clone_ref(py)),
            Self::Many(many) => Self::Many(many.clone_ref(py)),
        }
    }

    pub(super) fn tuple<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        match self {
            Self::None => Ok(PyTuple::empty(py)),
            Self::One(one) => PyTuple::new(py, [one.bind(py)]),
            Self::Many(many) => Ok(many.bind(py).clone()),
        }
    }
}

pub(super) struct Call {
    pub(super) callback: Py<PyAny>,
    pub(super) args: Args,
}

impl Call {
    fn clone_ref(&self, py: Python<'_>) -> Self {
        Self { callback: self.callback.clone_ref(py), args: self.args.clone_ref(py) }
    }

    pub(super) fn run(&self, py: Python<'_>) -> PyResult<()> {
        let callback = self.callback.as_ptr();
        // SAFETY: the pointers are of objects that `self` holds, and the GIL is held.
        unsafe {
            let result = match &self.args {
                Args::None => ffi::PyObject_Vectorcall(callback, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                Args::One(one) => {
                    let args = [one.as_ptr()];
                    ffi::PyObject_Vectorcall(callback, args.as_ptr().cast_mut(), 1, std::ptr::null_mut())
                }
                Args::Many(many) => ffi::PyObject_CallObject(callback, many.as_ptr()),
            };
            Bound::from_owned_ptr_or_err(py, result).map(drop)
        }
    }
}

struct Body {
    /// None once cancelled.
    call: Option<Call>,
    context: Option<Py<PyAny>>,
}

/// A call that failed, for the exception handler of the loop.
pub(super) struct Failed {
    pub(super) error: PyErr,
    pub(super) call: Call,
}

// No `freelist` of PyO3: an object taken from it is not tracked by the garbage
// collector again, and a loop held by its own handles is then never freed.
// CPython's allocator keeps free blocks of this size anyway.
#[pyclass(frozen, weakref, module = "vector2._engine", name = "LoopHandle")]
pub(super) struct Handle {
    body: Mutex<Body>,
    cancelled: AtomicBool,
    /// Of a timer: its time, and whether it is in the heap.
    when: Option<f64>,
    scheduled: AtomicBool,
    cancelled_timers: Option<Arc<AtomicUsize>>,
    /// A reader or a writer: it runs again, so a run keeps the call.
    again: bool,
}

impl Handle {
    pub(super) fn new(call: Call, context: Py<PyAny>, timer: Option<(f64, Arc<AtomicUsize>)>) -> Self {
        let (when, cancelled_timers) = timer.map_or((None, None), |(when, count)| (Some(when), Some(count)));
        Self {
            body: Mutex::new(Body { call: Some(call), context: Some(context) }),
            cancelled: AtomicBool::new(false),
            when,
            scheduled: AtomicBool::new(when.is_some()),
            cancelled_timers,
            again: false,
        }
    }

    /// The handle of a reader or a writer.
    pub(super) fn watching(call: Call, context: Py<PyAny>) -> Self {
        Self { again: true, ..Self::new(call, context, None) }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) fn unscheduled(&self) {
        self.scheduled.store(false, Ordering::Release);
    }

    pub(super) fn cancel_now(&self) {
        if self.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.scheduled.load(Ordering::Acquire)
            && let Some(count) = &self.cancelled_timers
        {
            count.fetch_add(1, Ordering::Relaxed);
        }
        // Dropped after the lock: a destructor may come back here.
        let call = lock(&self.body).call.take();
        drop(call);
    }

    fn held(&self, py: Python<'_>) -> (Option<Call>, Option<Py<PyAny>>) {
        let body = lock(&self.body);
        let call = body.call.as_ref().map(|call| call.clone_ref(py));
        (call, body.context.as_ref().map(|context| context.clone_ref(py)))
    }

    /// Calls in the context of the handle, unless it is cancelled.
    pub(super) fn run(&self, py: Python<'_>) -> Result<(), Failed> {
        let (call, context) = if self.again {
            self.held(py)
        } else {
            let mut body = lock(&self.body);
            (body.call.take(), body.context.take())
        };
        let (Some(call), Some(context)) = (call, context) else {
            return Ok(());
        };
        let result = enter(py, &context, &call);
        if !self.again {
            // `get_context` and, for a failure, the exception handler still ask.
            let mut body = lock(&self.body);
            body.context = Some(context);
            if result.is_err() {
                body.call = Some(call.clone_ref(py));
            }
        }
        result.map_err(|error| Failed { error, call })
    }
}

fn enter(py: Python<'_>, context: &Py<PyAny>, call: &Call) -> PyResult<()> {
    // SAFETY: the GIL is held; the context is left only when it was entered.
    if unsafe { ffi::PyContext_Enter(context.as_ptr()) } != 0 {
        return Err(PyErr::fetch(py));
    }
    let result = call.run(py);
    let left = unsafe { ffi::PyContext_Exit(context.as_ptr()) };
    result.and_then(|()| if left == 0 { Ok(()) } else { Err(PyErr::fetch(py)) })
}

#[pymethods]
impl Handle {
    fn cancel(&self) {
        self.cancel_now();
    }

    fn cancelled(&self) -> bool {
        self.is_cancelled()
    }

    fn get_context(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.held(py).1
    }

    fn when(&self) -> PyResult<f64> {
        self.when.ok_or_else(|| PyAttributeError::new_err("when"))
    }

    #[getter(_cancelled)]
    fn private_cancelled(&self) -> bool {
        self.is_cancelled()
    }

    #[getter(_callback)]
    fn private_callback(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.held(py).0.map(|call| call.callback)
    }

    #[getter(_args)]
    fn private_args<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyTuple>>> {
        self.held(py).0.map(|call| call.args.tuple(py)).transpose()
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let mut said = String::from(if self.when.is_some() { "<TimerHandle" } else { "<Handle" });
        if self.is_cancelled() {
            said.push_str(" cancelled");
        }
        if let Some(when) = self.when {
            said.push_str(&format!(" when={when}"));
        }
        if let Some(call) = self.held(py).0 {
            let source = py.import("asyncio.format_helpers")?.call_method1("_format_callback_source", (call.callback, call.args.tuple(py)?))?;
            said.push(' ');
            said.push_str(&source.extract::<String>()?);
        }
        said.push('>');
        Ok(said)
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        let Ok(body) = self.body.try_lock() else {
            return Ok(());
        };
        if let Some(call) = &body.call {
            visit.call(&call.callback)?;
            match &call.args {
                Args::None => {}
                Args::One(one) => visit.call(one)?,
                Args::Many(many) => visit.call(many)?,
            }
        }
        visit.call(&body.context)
    }

    fn __clear__(&self) {
        let (call, context) = {
            let mut body = lock(&self.body);
            (body.call.take(), body.context.take())
        };
        drop((call, context));
    }
}
