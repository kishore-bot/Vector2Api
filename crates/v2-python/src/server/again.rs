//! The Python objects that call back into the server, and what they keep.

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_core::{Access, Data, Identity, RawRequest, Value};

use super::Server;
use crate::pipe::Sink;
use crate::pulse::Trace;
use crate::reply;

/// The arguments of one call.
pub(super) struct Input {
    pub(super) caller: Option<usize>,
    pub(super) identity: Option<Box<Identity>>,
    pub(super) access: Option<Box<Access>>,
    pub(super) path: Vec<Value>,
    pub(super) args: Vec<Value>,
    pub(super) data: Option<Data>,
    pub(super) sink: Option<Py<Sink>>,
    pub(super) request: Option<Box<RawRequest>>,
    pub(super) client: Option<Box<std::net::IpAddr>>,
    /// The idempotency key, the current digest and the legacy digest of the request.
    pub(super) key: Option<(Box<str>, Box<str>, Box<str>)>,
}

/// Makes the arguments of one request again, as the client sent them, for a
/// handler that may run more than once, such as a command that is retried.
#[pyclass(module = "vector2._native")]
pub(super) struct Again {
    pub(super) server: Py<Server>,
    pub(super) handler: usize,
    pub(super) input: Input,
    pub(super) trace: Option<Trace>,
}

#[pymethods]
impl Again {
    fn __call__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        self.after(py, 0)
    }

    /// The arguments without the first `skip` ones, which are not made.
    fn after<'py>(&self, py: Python<'py>, skip: usize) -> PyResult<Bound<'py, PyTuple>> {
        let server = self.server.borrow(py);
        server.check_owner()?;
        let sources = server.handlers[self.handler].args.get(skip..);
        let args = server.args(
            py,
            sources.unwrap_or_default(),
            &self.input,
            self.trace.as_ref(),
        )?;
        PyTuple::new(py, args)
    }

    /// The request parts alone, as a `request` argument has them.
    fn request<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        self.server.borrow(py).check_owner()?;
        match &self.input.request {
            Some(raw) => reply::request_parts(py, raw),
            None => Err(PyRuntimeError::new_err("this route has no request")),
        }
    }

    /// The `Caller` of the request, or None on a public route.
    #[getter]
    fn caller<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let server = self.server.borrow(py);
        server.check_owner()?;
        server.caller(py, &self.input)
    }

    /// `(key, digest, legacy_digest)` when the client sent an `Idempotency-Key`.
    #[getter]
    fn key(&self) -> Option<(&str, &str, &str)> {
        self.input
            .key
            .as_ref()
            .map(|(key, digest, legacy)| (&**key, &**digest, &**legacy))
    }
}

/// Done callback of a waiting task.
#[pyclass]
pub(super) struct Done {
    pub(super) server: Py<Server>,
    pub(super) id: u64,
}

#[pymethods]
impl Done {
    fn __call__(&self, task: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = task.py();
        let server = self.server.borrow(py);
        server.check_owner()?;
        server.finished(py, self.server.bind(py), self.id, task)
    }
}
