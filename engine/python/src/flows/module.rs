//! A flow that a module gives (`Service::flow`), as the app reads it or passes it
//! on. Its items are single values: texts, numbers, booleans or bytes. The ask for items
//! goes on when a read is cancelled, so nothing is lost.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use bytes::Bytes;
use pyo3::IntoPyObjectExt;
use pyo3::exceptions::{PyRuntimeError, PyStopAsyncIteration};
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use v2_abi::{Cell, Value};
use v2_loader::{CallError, FlowReader};
use v2_schema::json;

use super::derived::{self, FlowOf};
use crate::bridge::answers::module_error;
use crate::host::{listen, signalled};

/// The most items of one ask.
pub(super) const BLOCK: usize = 64;

/// One item of a flow of a module.
pub(crate) enum Piece {
    Text(String),
    Int(i64),
    Bool(bool),
    /// Such as a piece of a file. It goes to Python only, not to a client as JSON.
    Data(Vec<u8>),
    /// A list or another value that this reader does not take.
    Other,
}

impl Piece {
    fn of(cell: &Cell<'_>) -> Self {
        match cell.get() {
            Value::Text(text) => Self::Text(text.to_owned()),
            Value::Int(number) => Self::Int(number),
            Value::Bool(flag) => Self::Bool(flag),
            Value::Bytes(bytes) => Self::Data(bytes.to_vec()),
            _ => Self::Other,
        }
    }

    /// The JSON of the item. False: it has none.
    pub(super) fn write(&self, out: &mut Vec<u8>) -> bool {
        match self {
            Self::Text(text) => json::write_str(out, text),
            Self::Int(number) => json::write_value(out, &v2_schema::Value::Int(*number)),
            Self::Bool(flag) => {
                out.extend_from_slice(if *flag { b"true" } else { b"false" })
            }
            Self::Data(_) | Self::Other => return false,
        }
        true
    }

    fn object<'py>(self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        match self {
            Self::Text(text) => text.into_bound_py_any(py),
            Self::Int(number) => number.into_bound_py_any(py),
            Self::Bool(flag) => flag.into_bound_py_any(py),
            Self::Data(bytes) => Ok(PyBytes::new(py, &bytes).into_any()),
            Self::Other => Err(PyRuntimeError::new_err(
                "this flow of a module gives more than texts, numbers, booleans and bytes",
            )),
        }
    }
}

/// The items that were taken, and where the next ones come from.
pub(crate) struct Source {
    pub ready: VecDeque<Piece>,
    /// None: the flow is over, failed or closed.
    pub reader: Option<FlowReader>,
    /// The bytes for a client that came before a failure.
    pub last: Option<Bytes>,
}

impl Source {
    /// The next item, or the end (`Ok(None)`). An error comes after the items
    /// before it, and is never a normal end.
    pub(super) fn poll(&mut self, waker: &Waker) -> Poll<Result<Option<Piece>, CallError>> {
        loop {
            if let Some(piece) = self.ready.pop_front() {
                return Poll::Ready(Ok(Some(piece)));
            }
            let Some(reader) = &mut self.reader else {
                return Poll::Ready(Ok(None));
            };
            match reader.poll_block(&mut Context::from_waker(waker), BLOCK) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => {
                    self.reader = None;
                    return Poll::Ready(Err(error));
                }
                Poll::Ready(Ok(None)) => self.reader = None,
                Poll::Ready(Ok(Some(block))) => {
                    self.ready.extend(block.items().iter().map(Piece::of));
                    if block.ended() {
                        self.reader = None;
                    }
                }
            }
        }
    }

    /// Waits for the first item, the end or the refusal, and takes nothing.
    pub(super) fn poll_first(&mut self, waker: &Waker) -> Poll<Result<(), CallError>> {
        self.poll(waker).map(|found| {
            if let Some(piece) = found? {
                self.ready.push_front(piece);
            }
            Ok(())
        })
    }
}

struct State {
    source: Source,
    /// The future that the read waits for.
    waiting: Option<Py<PyAny>>,
}

/// A flow of a module in the app. It has one reader. Dropping it closes it.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct ModuleFlow {
    state: Mutex<State>,
}

/// Wakes a future of asyncio from a thread of a module, without the GIL.
struct Signalled(Mutex<Option<Py<PyAny>>>);

impl Wake for Signalled {
    fn wake(self: Arc<Self>) {
        let future = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(future) = future {
            signalled(future);
        }
    }
}

impl ModuleFlow {
    pub(crate) fn new(reader: FlowReader) -> Self {
        let source = Source {
            ready: VecDeque::new(),
            reader: Some(reader),
            last: None,
        };
        Self {
            state: Mutex::new(State {
                source,
                waiting: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives up what it has, for an answer.
    pub(super) fn give(&self) -> Source {
        let empty = Source {
            ready: VecDeque::new(),
            reader: None,
            last: None,
        };
        std::mem::replace(&mut self.lock().source, empty)
    }
}

#[pymethods]
impl ModuleFlow {
    /// Each item as `function(item)`.
    fn map(slf: &Bound<'_, Self>, function: &Bound<'_, PyAny>) -> PyResult<FlowOf> {
        derived::map(slf.as_any(), function)
    }

    /// Only the items for which `function(item)` is true.
    fn filter(slf: &Bound<'_, Self>, function: &Bound<'_, PyAny>) -> PyResult<FlowOf> {
        derived::filter(slf.as_any(), function)
    }

    /// An item only after this many seconds without a newer one.
    fn debounce(slf: &Bound<'_, Self>, seconds: f64) -> PyResult<FlowOf> {
        derived::debounce(slf.as_any(), seconds)
    }

    fn __aiter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __anext__<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        let glue = slf.py().import("vector2._flows")?;
        glue.call_method1("next_item", (slf,))
    }

    /// `(True, item)`, or `(False, future)` to wait for and look again.
    fn _take<'py>(&self, py: Python<'py>) -> PyResult<(bool, Bound<'py, PyAny>)> {
        let older = self.lock().waiting.as_ref().map(|one| one.clone_ref(py));
        if let Some(older) = older
            && !older.call_method0(py, "done")?.is_truthy(py)?
        {
            return Err(PyRuntimeError::new_err(
                "a flow of a module takes one read at a time",
            ));
        }
        let found = self.lock().source.poll(Waker::noop());
        let found = match found {
            Poll::Ready(found) => found,
            Poll::Pending => {
                let running = py.import("asyncio")?.call_method0("get_running_loop")?;
                listen(&running)?;
                let future = running.call_method0("create_future")?;
                let held = Signalled(Mutex::new(Some(future.clone().unbind())));
                let waker = Waker::from(Arc::new(held));
                let mut state = self.lock();
                match state.source.poll(&waker) {
                    Poll::Ready(found) => found,
                    Poll::Pending => {
                        let old = state.waiting.replace(future.clone().unbind());
                        drop(state);
                        drop(old);
                        return Ok((false, future));
                    }
                }
            }
        };
        match found {
            Ok(Some(piece)) => Ok((true, piece.object(py)?)),
            Ok(None) => Err(PyStopAsyncIteration::new_err(())),
            Err(error) => Err(module_error(py, error)),
        }
    }

    /// Ends the flow. The module stops its work.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let source = self.give();
        let waiting = self.lock().waiting.take();
        drop(source);
        if let Some(future) = waiting {
            let wake = py.import("vector2._flows")?.getattr("wake")?;
            wake.call1((future,))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Poll, Waker};

    use super::{Piece, Source};

    #[test]
    fn a_look_at_the_first_item_takes_nothing() {
        let text = |text: &str| Piece::Text(text.to_owned());
        let mut source = Source { ready: [text("a"), text("b")].into(), reader: None, last: None };
        assert!(matches!(source.poll_first(Waker::noop()), Poll::Ready(Ok(()))));
        for wanted in ["a", "b"] {
            let found = source.poll(Waker::noop());
            assert!(matches!(found, Poll::Ready(Ok(Some(Piece::Text(one)))) if one == wanted));
        }
        // The end is no refusal.
        assert!(matches!(source.poll_first(Waker::noop()), Poll::Ready(Ok(()))));
        assert!(source.ready.is_empty());
    }
}
