//! A call on the asyncio loop: whose it is and where its result goes.

use pyo3::prelude::*;
use pyo3::types::PyDict;
use tokio::sync::oneshot;

use crate::inbox::Answer;
use crate::pipe::Sink;
use crate::pulse::Trace;

/// The request that a result belongs to, and the handler that answers it.
#[derive(Clone, Copy)]
pub(super) struct Who {
    pub(super) id: u64,
    pub(super) handler: usize,
}

/// A handler that is waiting for something.
pub(super) struct Waiting {
    pub(super) task: Py<PyAny>,
    pub(super) handler: usize,
    pub(super) output: Output,
    pub(super) trace: Option<Trace>,
}

/// Where the result of a handler goes.
pub(super) enum Output {
    Once(oneshot::Sender<Answer>),
    Stream(Py<Sink>),
}

impl Output {
    pub(super) fn clone_sink(&self, py: Python<'_>) -> Option<Py<Sink>> {
        match self {
            Self::Once(_) => None,
            Self::Stream(sink) => Some(sink.clone_ref(py)),
        }
    }
}

/// What the asyncio loop provides once the server has started.
pub(super) struct Loop {
    pub(super) task_type: Py<PyAny>,
    /// `loop=..., eager_start=True`
    pub(super) task_options: Py<PyDict>,
    pub(super) event_loop: Py<PyAny>,
    /// `contextvars.copy_context`
    pub(super) copy_context: Py<PyAny>,
}

pub(super) enum Started<'py> {
    Value(Bound<'py, PyAny>),
    Task(Bound<'py, PyAny>),
}
