//! What a line in the log says about the request it was written in. One context
//! variable (`vector2._logs.request`) holds it, so tasks and threads that a
//! handler starts say the same.

use std::sync::Arc;

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use v2_core::request_id::{self, Current, RequestId};

use crate::declare::{Operation, WorkInfo};

#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Tag {
    id: Arc<RequestId>,
    kind: &'static str,
    of: Of,
}

/// What the lines name as `route`.
pub(crate) enum Of {
    Route(Arc<Operation>),
    /// The marked method that a module runs.
    Work(Arc<WorkInfo>),
}

#[pymethods]
impl Tag {
    #[getter]
    fn request_id(&self) -> &str {
        self.id.get()
    }

    #[getter]
    fn kind(&self) -> &str {
        match &self.of {
            Of::Route(_) => self.kind,
            // `jobs`, `events` and so on: the module that runs the method.
            Of::Work(info) => &info.module,
        }
    }

    /// The template of the path, never the path that was asked for.
    #[getter]
    fn route(&self) -> &str {
        match &self.of {
            Of::Route(operation) => &operation.path,
            Of::Work(info) => &info.name,
        }
    }

    #[getter]
    fn trace_id(&self) -> Option<String> {
        self.id.trace_id()
    }
}

impl Tag {
    pub(crate) fn path(&self) -> &str {
        self.route()
    }

    pub(crate) fn sort(&self) -> &str {
        self.kind()
    }

    pub(crate) fn trace(&self) -> Option<String> {
        self.id.trace_id()
    }

    pub(crate) fn new(id: Arc<RequestId>, kind: &'static str, of: Of) -> Self {
        Self { id, kind, of }
    }
}

fn variable(py: Python<'_>) -> PyResult<&Py<PyAny>> {
    static VARIABLE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    VARIABLE.get_or_try_init(py, || py.import("vector2._logs")?.getattr("request").map(Bound::unbind))
}

/// The tag is the one of this context and thread until this is dropped.
pub(crate) struct Tagged<'py> {
    py: Python<'py>,
    token: Bound<'py, PyAny>,
    _current: Current,
}

pub(crate) fn enter(py: Python<'_>, tag: Tag) -> PyResult<Tagged<'_>> {
    let current = request_id::enter(tag.id.clone());
    let tag = Bound::new(py, tag)?;
    let variable = variable(py)?;
    // SAFETY: attached; the variable is a `ContextVar`. The result is a new
    // reference, or null with an exception set.
    let token = unsafe {
        let token = ffi::PyContextVar_Set(variable.as_ptr(), tag.as_ptr());
        Bound::from_owned_ptr_or_err(py, token)?
    };
    Ok(Tagged { py, token, _current: current })
}

impl Drop for Tagged<'_> {
    fn drop(&mut self) {
        let Ok(variable) = variable(self.py) else { return };
        // SAFETY: attached; the token was made by this variable in this context.
        if unsafe { ffi::PyContextVar_Reset(variable.as_ptr(), self.token.as_ptr()) } != 0 {
            PyErr::fetch(self.py).write_unraisable(self.py, None);
        }
    }
}

/// For a callback, which runs in a copy of the context of its request: makes the
/// id of that request the one of this thread, for a 500 and its line.
pub(crate) fn resumed(py: Python<'_>) -> Option<Current> {
    let variable = variable(py).ok()?;
    let mut found = std::ptr::null_mut();
    // SAFETY: attached; a found value is a new reference.
    let value = unsafe {
        if ffi::PyContextVar_Get(variable.as_ptr(), std::ptr::null_mut(), &raw mut found) != 0 {
            PyErr::fetch(py).write_unraisable(py, None);
            return None;
        }
        Bound::from_owned_ptr_or_opt(py, found)?
    };
    let tag = value.cast::<Tag>().ok()?;
    Some(request_id::enter(tag.get().id.clone()))
}
