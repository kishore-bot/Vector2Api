//! `LoopHandle`: unified `asyncio.Handle` / `asyncio.TimerHandle` with
//! lock-free GIL-guarded body, inline 0/1-arg vectorcall, and pool recycling.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pyo3::exceptions::PyAttributeError;
use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::types::PyTuple;

use super::gil::GilCell;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns `true` when `obj` currently has at least one live weak reference.
///
/// # Safety
/// `obj` must be a valid live Python object supporting weakrefs, and the GIL must be held.
#[inline]
pub(super) unsafe fn has_weakrefs(obj: *mut ffi::PyObject) -> bool {
    let listptr = unsafe { ffi::PyObject_GET_WEAKREFS_LISTPTR(obj) };
    !listptr.is_null() && unsafe { !(*listptr).is_null() }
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

    #[inline]
    pub(super) fn dispose(self, py: Python<'_>) {
        match self {
            Self::None => {}
            Self::One(one) => super::gil::drop_py(py, one),
            Self::Many(many) => super::gil::drop_py(py, many),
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

    #[inline]
    pub(super) fn dispose(self, py: Python<'_>) {
        super::gil::drop_py(py, self.callback);
        self.args.dispose(py);
    }

    #[inline]
    pub(super) fn run(&self, py: Python<'_>) -> PyResult<()> {
        let callback = self.callback.as_ptr();
        // SAFETY: the pointers are held by `self`, and the GIL is held.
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

#[derive(Default)]
struct Body {
    /// None once cancelled or consumed (or pooled).
    call: Option<Call>,
    context: Option<Py<PyAny>>,
}

#[cold]
#[inline(never)]
fn failed(error: PyErr, call: Call) -> Box<Failed> {
    Box::new(Failed { error, call })
}

#[cold]
#[inline(never)]
fn dispose_body(py: Python<'_>, old_call: Option<Call>, old_context: Option<Py<PyAny>>) {
    if let Some(call) = old_call {
        call.dispose(py);
    }
    if let Some(context) = old_context {
        super::gil::drop_py(py, context);
    }
}

/// A call that failed, for the exception handler of the loop.
pub(super) struct Failed {
    pub(super) error: PyErr,
    pub(super) call: Call,
}

#[pyclass(frozen, weakref, module = "vector2._engine", name = "LoopHandle")]
pub(super) struct Handle {
    body: GilCell<Body>,
    cancelled: AtomicBool,
    when: f64,
    scheduled: AtomicBool,
    cancelled_timers: Option<Arc<AtomicUsize>>,
    again: bool,
    is_timer: bool,
}

impl Handle {
    pub(super) fn new(call: Call, context: Py<PyAny>, timer: Option<(f64, Arc<AtomicUsize>)>) -> Self {
        let (is_timer, when, cancelled_timers) = match timer {
            Some((w, count)) => (true, w, Some(count)),
            None => (false, 0.0, None),
        };
        Self {
            body: GilCell::new(Body { call: Some(call), context: Some(context) }),
            cancelled: AtomicBool::new(false),
            when,
            scheduled: AtomicBool::new(is_timer),
            cancelled_timers,
            again: false,
            is_timer,
        }
    }

    /// The handle of a reader or a writer.
    pub(super) fn watching(call: Call, context: Py<PyAny>) -> Self {
        Self { again: true, ..Self::new(call, context, None) }
    }

    /// Re-initializes a pooled non-timer handle with a new call and context.
    #[inline]
    pub(super) fn reuse(&self, py: Python<'_>, call: Call, context: Py<PyAny>) {
        debug_assert!(!self.cancelled.load(Ordering::Relaxed));
        debug_assert!(!self.scheduled.load(Ordering::Relaxed));
        let (old_call, old_ctx) = self.body.with(py, |body| {
            debug_assert!(body.call.is_none() && body.context.is_none());
            (body.call.replace(call), body.context.replace(context))
        });
        if old_call.is_some() || old_ctx.is_some() {
            dispose_body(py, old_call, old_ctx);
        }
    }

    /// Clears references if this is a one-shot non-timer handle eligible for pooling.
    #[inline]
    pub(super) fn try_reset_for_pool(&self, py: Python<'_>) -> bool {
        if self.again || self.is_timer {
            return false;
        }
        self.cancelled.store(false, Ordering::Relaxed);
        let (call, context) = self.body.with(py, |body| (body.call.take(), body.context.take()));
        if let Some(call) = call {
            call.dispose(py);
        }
        if let Some(context) = context {
            super::gil::drop_py(py, context);
        }
        true
    }

    #[inline]
    pub(super) fn is_one_shot(&self) -> bool {
        !self.again && !self.is_timer
    }

    #[inline]
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    #[inline]
    pub(super) fn unscheduled(&self) {
        self.scheduled.store(false, Ordering::Relaxed);
    }

    pub(super) fn cancel_now(&self, py: Python<'_>) {
        if self.cancelled.swap(true, Ordering::Relaxed) {
            return;
        }
        if self.scheduled.load(Ordering::Relaxed)
            && let Some(count) = &self.cancelled_timers
        {
            count.fetch_add(1, Ordering::Relaxed);
        }
        // Dropped outside the GilCell borrow: a destructor may come back here.
        if let Some(call) = self.body.with(py, |body| body.call.take()) {
            call.dispose(py);
        }
    }

    fn held(&self, py: Python<'_>) -> (Option<Call>, Option<Py<PyAny>>) {
        self.body.with(py, |body| {
            let call = body.call.as_ref().map(|call| call.clone_ref(py));
            (call, body.context.as_ref().map(|context| context.clone_ref(py)))
        })
    }

    /// Runs a uniquely-owned one-shot handle, moving its call & context out
    /// directly so it can be re-pooled without cloning context or resetting.
    #[inline]
    pub(super) fn run_owned(&self, py: Python<'_>) -> Result<(), Box<Failed>> {
        if self.is_cancelled() {
            self.cancelled.store(false, Ordering::Relaxed);
            let (call, context) = self.body.with(py, |body| (body.call.take(), body.context.take()));
            if let Some(call) = call {
                call.dispose(py);
            }
            if let Some(context) = context {
                super::gil::drop_py(py, context);
            }
            return Ok(());
        }
        let (Some(call), Some(context)) = self.body.with(py, |body| (body.call.take(), body.context.take())) else {
            self.cancelled.store(false, Ordering::Relaxed);
            return Ok(());
        };
        let result = enter(py, &context, &call);
        super::gil::drop_py(py, context);
        match result {
            Ok(()) => {
                call.dispose(py);
                Ok(())
            }
            Err(error) => Err(failed(error, call)),
        }
    }

    /// Calls in the context of the handle, unless it is cancelled.
    #[inline]
    pub(super) fn run(&self, py: Python<'_>) -> Result<(), Box<Failed>> {
        if self.is_cancelled() {
            return Ok(());
        }
        let (call, context) = if self.again {
            self.held(py)
        } else {
            self.body.with(py, |body| {
                (body.call.take(), body.context.as_ref().map(|context| context.clone_ref(py)))
            })
        };
        let (Some(call), Some(context)) = (call, context) else {
            return Ok(());
        };
        let result = enter(py, &context, &call);
        if !self.again && result.is_err() {
            // Keep `call` for the exception handler.
            let old = self.body.with(py, |body| body.call.replace(call.clone_ref(py)));
            if let Some(old) = old {
                old.dispose(py);
            }
        }
        super::gil::drop_py(py, context);
        match result {
            Ok(()) => {
                call.dispose(py);
                Ok(())
            }
            Err(error) => Err(failed(error, call)),
        }
    }
}

#[inline]
fn enter(py: Python<'_>, context: &Py<PyAny>, call: &Call) -> PyResult<()> {
    // SAFETY: GIL is held; context is exited only when entered.
    if unsafe { ffi::PyContext_Enter(context.as_ptr()) } != 0 {
        return Err(PyErr::fetch(py));
    }
    let result = call.run(py);
    let left = unsafe { ffi::PyContext_Exit(context.as_ptr()) };
    // Taken in every case: an error that stays behind would come up in code that follows.
    let leaving = if left == 0 { Ok(()) } else { Err(PyErr::fetch(py)) };
    result.and(leaving)
}

#[pymethods]
impl Handle {
    fn cancel(&self, py: Python<'_>) {
        self.cancel_now(py);
    }

    fn cancelled(&self) -> bool {
        self.is_cancelled()
    }

    fn get_context(&self, py: Python<'_>) -> Option<Py<PyAny>> {
        self.held(py).1
    }

    fn when(&self) -> PyResult<f64> {
        if self.is_timer { Ok(self.when) } else { Err(PyAttributeError::new_err("when")) }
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
        let mut said = String::from(if self.is_timer { "<TimerHandle" } else { "<Handle" });
        if self.is_cancelled() {
            said.push_str(" cancelled");
        }
        if self.is_timer {
            said.push_str(&format!(" when={}", self.when));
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
        self.body
            .traverse(|body| {
                if let Some(call) = &body.call {
                    visit.call(&call.callback)?;
                    match &call.args {
                        Args::None => {}
                        Args::One(one) => visit.call(one)?,
                        Args::Many(many) => visit.call(many)?,
                    }
                }
                visit.call(&body.context)
            })
            .unwrap_or(Ok(()))
    }

    fn __clear__(&self, py: Python<'_>) {
        let (call, context) = self.body.with(py, |body| (body.call.take(), body.context.take()));
        dispose_body(py, call, context);
    }
}
