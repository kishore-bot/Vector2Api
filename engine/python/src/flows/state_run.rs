//! The one computation of a key, as `vector2._state` drives it: drain the
//! events, run, send, and wait for the next event or for the last reader.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyTuple};
use v2_flow::{Got, Producer, Reader};
use v2_security::{Identity, Verified};

use super::event::{Item, Why};
use super::reading::{calling, waiter};
use super::scope::Scope;
use super::state::{States, VALUE_MAX};
use crate::declare::StateMethod;
use crate::host::Asker;

struct Run {
    /// Of the events of `on`, for the tenant.
    events: Vec<Reader<Item, Why>>,
    /// None: the computation is over.
    producer: Option<Producer<Item, Why>>,
    /// An event came since the last run began.
    dirty: bool,
    /// Cancels the task when the channel of the key ends. It is the one waker
    /// that the producer ever gets.
    ended: Waker,
}

impl Run {
    /// Takes the events that are there. False: nobody reads any more, or the
    /// app stops.
    fn drain(&mut self, waker: &Waker) -> bool {
        let Some(producer) = &mut self.producer else {
            return false;
        };
        if producer.poll_ended(&mut Context::from_waker(&self.ended)).is_ready() {
            return false;
        }
        let cx = &mut Context::from_waker(waker);
        let mut block = Vec::new();
        for reader in &mut self.events {
            loop {
                block.clear();
                match reader.poll_block(cx, 64, &mut block) {
                    Poll::Pending => break,
                    Poll::Ready(Ok(Got::More)) => self.dirty = true,
                    // A closed channel is always ready: the end.
                    Poll::Ready(_) => return false,
                }
            }
        }
        true
    }
}

#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct StateRun {
    states: Arc<States>,
    method: Py<PyAny>,
    values: Py<PyTuple>,
    tenant: Arc<str>,
    user: Arc<str>,
    spec: Arc<StateMethod>,
    run: Mutex<Run>,
}

impl StateRun {
    #[allow(clippy::too_many_arguments)] // The parts of one run, made in one place.
    pub(super) fn new(
        states: Arc<States>,
        method: Py<PyAny>,
        values: Py<PyTuple>,
        (tenant, user): (Arc<str>, Arc<str>),
        spec: Arc<StateMethod>,
        events: Vec<Reader<Item, Why>>,
        producer: Producer<Item, Why>,
    ) -> Self {
        let ended = Waker::noop().clone();
        let run = Mutex::new(Run { events, producer: Some(producer), dirty: false, ended });
        Self { states, method, values, tenant, user, spec, run }
    }

    fn lock(&self) -> MutexGuard<'_, Run> {
        self.run.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[pymethods]
impl StateRun {
    /// `Board.live`, for a message that names the method.
    #[getter]
    fn name(&self, py: Python<'_>) -> PyResult<String> {
        self.method.bind(py).getattr("__qualname__")?.extract()
    }

    /// Whether the app of this run has stopped its `@state` methods.
    #[getter]
    fn closed(&self) -> bool {
        self.states.closed()
    }

    /// Called once, by the task itself, before the first `begin`.
    fn watch(&self, py: Python<'_>) -> PyResult<()> {
        let asyncio = py.import("asyncio")?;
        let running = asyncio.call_method0("get_running_loop")?;
        let task = asyncio.call_method0("current_task")?;
        let ended = py.import("vector2._state")?.getattr("ended")?;
        self.lock().ended = calling(running, ended, task);
        Ok(())
    }

    /// Before a run: what came until now is covered by it. False: stop.
    fn begin(&self) -> bool {
        let mut run = self.lock();
        let goes = run.drain(Waker::noop());
        run.dirty = false;
        goes
    }

    /// True: run again. False: stop. Else a future to await, then ask again.
    fn changed<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let answer = |yes: bool| Ok(PyBool::new(py, yes).to_owned().into_any());
        let (future, waker) = waiter(py)?;
        let mut run = self.lock();
        if !run.drain(&waker) {
            return answer(false);
        }
        match run.dirty {
            true => answer(true),
            false => Ok(future),
        }
    }

    /// The value of a run, for all readers. Equal JSON is not sent again.
    fn give(&self, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let json = self.states.encoder.encode_as(value, self.spec.promise.as_ref())?;
        if json.len() > VALUE_MAX {
            return Err(PyRuntimeError::new_err(format!(
                "the value has {} bytes as JSON and may have {VALUE_MAX}: give a smaller part of it",
                json.len()
            )));
        }
        let item = Item {
            object: Some(value.clone().unbind()),
            json: Bytes::from(json),
            place: 0,
            id: None,
        };
        if let Some(producer) = &mut self.lock().producer {
            // Fails when the last reader has left: nobody to tell.
            let _ = producer.send(item);
        }
        Ok(())
    }

    /// All readers of the key get this error, and the next `.flow()` starts again.
    fn fail(&self, error: Bound<'_, PyAny>) {
        let producer = self.lock().producer.take();
        if let Some(producer) = producer {
            producer.fail(error.unbind());
        }
    }

    /// The normal end. Does nothing after `fail`.
    fn close(&self) {
        let mut run = self.lock();
        let (producer, events) = (run.producer.take(), std::mem::take(&mut run.events));
        let ended = std::mem::replace(&mut run.ended, Waker::noop().clone());
        drop(run);
        drop(ended);
        if let Some(producer) = producer {
            producer.finish();
        }
        drop(events);
    }

    /// The method with its arguments: a coroutine.
    fn call<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        self.method.bind(py).call1(self.values.bind(py))
    }

    /// The scope of the events for a run: it reads only.
    fn scope(&self) -> Scope {
        Scope::new(Some(self.tenant.clone()), true, false).of(self.user.clone(), None)
    }

    /// Who the modules are told, when one asks: the tenant and the user, with no
    /// permission at all, and as a limited credential.
    fn asker(&self) -> PyResult<Option<Asker>> {
        if !self.states.asks {
            return Ok(None);
        }
        let (tenant, user) = (self.tenant.to_string(), self.user.to_string());
        let identity = Identity::new(tenant, user, Vec::new(), Some(Vec::new()));
        Asker::open(Verified::new(Arc::new(identity)), 0, None).map(Some)
    }

    #[getter]
    fn tenant(&self) -> &str {
        &self.tenant
    }

    #[getter]
    fn at_most(&self) -> f64 {
        self.spec.at_most
    }

    #[getter]
    fn deadline(&self) -> f64 {
        self.states.deadline
    }
}
