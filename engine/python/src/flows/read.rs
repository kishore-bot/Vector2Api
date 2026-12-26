//! What `Flow[T]` is in the app, and one reader of it.
//!
//! The injected object belongs to all tenants and holds no reader. `aiter` of it
//! makes a reader for the tenant of the request. A read takes an item only when
//! it hands it over, so a cancelled read loses nothing.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use pyo3::exceptions::{PyRuntimeError, PyStopAsyncIteration, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_flow::{Got, Reader, Refused};

use super::answer::Taken;
use super::event::{Event, Item};
use super::module::ModuleFlow;
use super::scope;
use super::send::key;
use crate::host::Asker;

/// The most events that one look takes out of the channel.
const BLOCK: usize = 64;

/// The events of one type, of the tenant who reads them.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Flow {
    event: Arc<Event>,
}

impl Flow {
    pub(super) fn new(event: Arc<Event>) -> Self {
        Self { event }
    }

    /// A new reader for the tenant here. None: the app stops.
    fn join(&self, py: Python<'_>) -> PyResult<Option<Reader<Item, String>>> {
        let scope = scope::current(py)?;
        let key = key(&self.event, scope.as_ref(), "Flow")?;
        match self.event.channels().join(&key) {
            Ok(reader) => Ok(Some(reader)),
            Err(Refused::Closed) => Ok(None),
            Err(error) => {
                let unavailable = py.import("vector2.errors")?.getattr("Unavailable")?;
                let text = format!("{}: {error}", self.event.name);
                Err(PyErr::from_value(unavailable.call1((text,))?))
            }
        }
    }
}

#[pymethods]
impl Flow {
    fn __aiter__(&self, py: Python<'_>) -> PyResult<FlowReading> {
        Ok(FlowReading::new(self.join(py)?))
    }

    fn __anext__(&self) -> PyResult<()> {
        Err(PyTypeError::new_err(format!(
            "Flow[{0}] is shared by all requests. Get a reader first: events = aiter(flow), then \
             anext(events).",
            self.event.name
        )))
    }

    #[classmethod]
    fn __class_getitem__<'py>(
        cls: &Bound<'py, PyType>,
        item: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let types = cls.py().import("types")?;
        types.getattr("GenericAlias")?.call1((cls, item))
    }
}

struct State {
    reader: Option<Reader<Item, String>>,
    ready: VecDeque<Arc<Item>>,
    /// The future that the read waits for.
    waiting: Option<Py<PyAny>>,
    missed: u64,
}

/// One reader of a flow. Leaving its loop and dropping it closes it.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct FlowReading {
    state: Mutex<State>,
}

impl FlowReading {
    fn new(reader: Option<Reader<Item, String>>) -> Self {
        Self {
            state: Mutex::new(State {
                reader,
                ready: VecDeque::new(),
                waiting: None,
                missed: 0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// The next item, or the end (`Ready(None)`), or `Pending` with the waker
    /// kept by the channel.
    fn next(&mut self, waker: &Waker) -> Poll<Option<Arc<Item>>> {
        if let Some(item) = self.ready.pop_front() {
            return Poll::Ready(Some(item));
        }
        let Some(reader) = &mut self.reader else {
            return Poll::Ready(None);
        };
        let mut block = Vec::new();
        let got = reader.poll_block(&mut Context::from_waker(waker), BLOCK, &mut block);
        self.missed = reader.missed();
        match got {
            Poll::Pending => Poll::Pending,
            // A channel of events is closed, never failed.
            Poll::Ready(got) => {
                if !matches!(got, Ok(Got::More)) {
                    self.reader = None;
                }
                self.ready.extend(block);
                Poll::Ready(self.ready.pop_front())
            }
        }
    }
}

/// Wakes a future of asyncio, from whatever thread sends.
struct Woken {
    event_loop: Py<PyAny>,
    resolve: Py<PyAny>,
    future: Py<PyAny>,
}

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        // None while Python shuts down.
        Python::try_attach(|py| {
            let arguments = (self.resolve.clone_ref(py), self.future.clone_ref(py));
            // Fails when the loop is closed, and then nobody waits.
            let _ = self
                .event_loop
                .call_method1(py, "call_soon_threadsafe", arguments);
        });
    }
}

#[pymethods]
impl FlowReading {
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
                "a reader of a flow takes one read at a time. Use aiter() again for a second one.",
            ));
        }
        let found = self.lock().next(Waker::noop());
        let found = match found {
            Poll::Ready(found) => found,
            Poll::Pending => {
                let running = py.import("asyncio")?.call_method0("get_running_loop")?;
                let future = running.call_method0("create_future")?;
                let woken = Woken {
                    event_loop: running.unbind(),
                    resolve: py.import("vector2._flows")?.getattr("wake")?.unbind(),
                    future: future.clone().unbind(),
                };
                let waker = Waker::from(Arc::new(woken));
                let mut state = self.lock();
                // Looked at again with the real waker, so no send falls between.
                match state.next(&waker) {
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
            Some(item) => Ok((true, item.object.bind(py).clone())),
            None => Err(PyStopAsyncIteration::new_err(())),
        }
    }

    /// How many events this reader lost because it was too slow.
    #[getter]
    fn missed(&self) -> u64 {
        self.lock().missed
    }

    /// Ends this reader. A read that waits gets the end.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let mut state = self.lock();
        let reader = state.reader.take();
        let ready = std::mem::take(&mut state.ready);
        let waiting = state.waiting.take();
        drop(state);
        drop((reader, ready));
        if let Some(future) = waiting {
            let wake = py.import("vector2._flows")?.getattr("wake")?;
            wake.call1((future,))?;
        }
        Ok(())
    }
}

/// What a `@stream` returned, for the answer: a flow gets its reader now, a
/// reader gives up what it has.
pub(crate) fn take(value: &Bound<'_, PyAny>, asker: Option<&Asker>) -> PyResult<Taken> {
    if let Ok(flow) = value.cast::<ModuleFlow>() {
        let mut source = flow.get().give();
        // The module still streams after the handler: the asker of the request
        // lives as long as the flow.
        if let Some(reader) = &mut source.reader
            && let Some(handle) = asker.and_then(Asker::give)
        {
            reader.hold_handle(handle);
        }
        return Ok(Taken::module(source));
    }
    if let Ok(flow) = value.cast::<Flow>() {
        let reader = flow.get().join(value.py())?;
        return Ok(Taken::new(VecDeque::new(), reader));
    }
    let Ok(reading) = value.cast::<FlowReading>() else {
        return Err(PyTypeError::new_err(format!(
            "a @stream that returns Flow[T] must return an injected flow or a flow of a module, not a {}",
            value.get_type().name()?
        )));
    };
    let mut state = reading.get().lock();
    let reader = state.reader.take();
    let ready = std::mem::take(&mut state.ready);
    Ok(Taken::new(ready, reader))
}
