//! One reader of a `Flow[T]`. It takes an item only when it hands it over, so a
//! cancelled read loses nothing. A reader of a durable type can be filled with
//! the stored events that came before.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use pyo3::exceptions::{PyRuntimeError, PyStopAsyncIteration};
use pyo3::prelude::*;
use v2_flow::{Fault, Got, Reader};

use super::derived::{self, FlowOf};
use super::event::{Event, Item, Why};
use super::read::{BLOCK, Flow, stored};
use crate::bridge::promise::Promise;
use crate::declare::StateMethod;

pub(super) struct State {
    pub(super) reader: Option<Reader<Item, Why>>,
    pub(super) ready: VecDeque<Arc<Item>>,
    /// Why the flow failed, told once after its last item.
    failed: Option<Fault<Arc<Why>>>,
    /// The future that the read waits for.
    waiting: Option<Py<PyAny>>,
    missed: u64,
    /// Stored events: the place of the last one that was read from the table.
    pub(super) past: i64,
    pub(super) durable: bool,
    /// The id of the last stored event that was handed over.
    last: Option<Box<str>>,
}

/// What the items of a flow were written as.
pub(super) enum Of {
    Event(Arc<Event>),
    State(Arc<StateMethod>),
}

impl Of {
    pub(super) fn promise(&self) -> Option<&Promise> {
        match self {
            Self::Event(event) => event.promise.as_ref(),
            Self::State(state) => state.promise.as_ref(),
        }
    }
}

/// One reader of a flow. Leaving its loop and dropping it closes it.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct FlowReading {
    state: Mutex<State>,
    /// None: only in tests.
    pub(super) of: Option<Of>,
}

impl FlowReading {
    pub(super) fn new(reader: Option<Reader<Item, Why>>, durable: bool, of: Option<Of>) -> Self {
        Self {
            of,
            state: Mutex::new(State {
                reader,
                ready: VecDeque::new(),
                failed: None,
                waiting: None,
                missed: 0,
                past: 0,
                durable,
                last: None,
            }),
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl FlowReading {
    /// A stored event is never skipped in silence.
    fn whole(&self) -> PyResult<()> {
        let state = self.lock();
        if state.durable && state.missed > 0 {
            return Err(PyRuntimeError::new_err(
                "this reader fell behind and events are missing from it. Start again with \
                 await flow.after(reader.last_id)",
            ));
        }
        Ok(())
    }
}

impl State {
    /// The next item, or the end (`Ready(None)`), or `Pending` with the waker
    /// kept by the channel.
    fn next(&mut self, waker: &Waker) -> Poll<Option<Arc<Item>>> {
        loop {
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
                Poll::Pending => return Poll::Pending,
                // A channel of events is closed; a `@state` may fail.
                Poll::Ready(got) => {
                    // Nothing after a gap is handed over: the caller would go
                    // on after it, and lose the gap in silence.
                    if self.durable && self.missed > 0 {
                        self.reader = None;
                        return Poll::Ready(None);
                    }
                    if !matches!(got, Ok(Got::More)) {
                        self.reader = None;
                    }
                    if let Err(fault) = got {
                        self.failed = Some(fault);
                    }
                    // What came from the table already is not given twice.
                    block.retain(|item| item.place == 0 || item.place > self.past);
                    self.ready.extend(block);
                }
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

/// A new future of the running loop, and the waker that resolves it.
pub(super) fn waiter(py: Python<'_>) -> PyResult<(Bound<'_, PyAny>, Waker)> {
    let running = py.import("asyncio")?.call_method0("get_running_loop")?;
    let future = running.call_method0("create_future")?;
    let wake = py.import("vector2._flows")?.getattr("wake")?;
    let waker = calling(running, wake, future.clone());
    Ok((future, waker))
}

/// A waker that has `event_loop` call `function(value)`, from any thread.
pub(super) fn calling(event_loop: Bound<'_, PyAny>, function: Bound<'_, PyAny>, value: Bound<'_, PyAny>) -> Waker {
    let woken = Woken {
        event_loop: event_loop.unbind(),
        resolve: function.unbind(),
        future: value.unbind(),
    };
    Waker::from(Arc::new(woken))
}

#[pymethods]
impl FlowReading {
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
        self.whole()?;
        let older = self.lock().waiting.as_ref().map(|one| one.clone_ref(py));
        if let Some(older) = older
            && !older.call_method0(py, "done")?.is_truthy(py)?
        {
            return Err(PyRuntimeError::new_err(
                "a reader of a flow takes one read at a time. Use aiter() again for a second one.",
            ));
        }
        let found = loop {
            match self.lock().next(Waker::noop()) {
                // A stored event of another shape has no object here.
                Poll::Ready(Some(item)) if item.object.is_none() => {}
                other => break other,
            }
        };
        let found = match found {
            Poll::Ready(found) => found,
            Poll::Pending => {
                let (future, waker) = waiter(py)?;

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
        // The look may have found the gap.
        self.whole()?;
        match found {
            Some(item) => match &item.object {
                Some(object) => {
                    self.lock().last = item.id.clone();
                    Ok((true, object.bind(py).clone()))
                }
                // Came between the two looks: the next read goes on after it.
                None => self._take(py),
            },
            None => match self.lock().failed.take() {
                Some(Fault::Failed(error)) => Err(PyErr::from_value(error.bind(py).clone())),
                Some(Fault::Dropped) => Err(PyRuntimeError::new_err("the computation of this flow is gone")),
                None => Err(PyStopAsyncIteration::new_err(())),
            },
        }
    }

    /// The stored events after the last one of the client, `(id, place, data)`.
    /// With `more` there are others: the reader ends after these, and the client
    /// asks again after the last one, so that none is left out.
    fn _resume(
        slf: &Bound<'_, Self>,
        flow: &Bound<'_, Flow>,
        items: Vec<(String, i64, String)>,
        more: bool,
        // The id and place of the event that the client has already.
        after: (String, i64),
    ) -> PyResult<()> {
        let (py, (last, at)) = (slf.py(), after);
        let event = &flow.get().event;
        let mut read = VecDeque::with_capacity(items.len());
        let mut past = at;
        for (id, place, data) in items {
            read.push_back(Arc::new(stored(py, event, place, &id, data.as_bytes())?));
            past = place;
        }
        let mut state = slf.get().lock();
        state.ready = read;
        state.past = past;
        state.last = Some(last.into());
        let dropped = if more { state.reader.take() } else { None };
        drop(state);
        drop(dropped);
        Ok(())
    }

    /// The id of the last stored event that this reader gave, for
    /// `flow.after(...)`. None before the first, and for other events.
    #[getter]
    fn last_id(&self) -> Option<String> {
        self.lock().last.as_deref().map(str::to_owned)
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

#[cfg(test)]
mod tests {
    use std::task::{Poll, Waker};

    use bytes::Bytes;
    use v2_flow::{Hub, Setting};

    use super::{FlowReading, Item};

    fn item(place: i64) -> Item {
        Item { object: None, json: Bytes::new(), place, id: None }
    }

    /// What came from the table is not given twice, and nothing after a gap.
    #[test]
    fn a_stored_event_is_given_once_and_never_after_a_gap() {
        let hub: Hub<u8, Item, super::Why> = Hub::new(Setting::default().buffer(2), 1);
        let reading = FlowReading::new(Some(hub.join(&0).expect("room")), true, None);
        reading.lock().past = 1;
        for place in 1..=2 {
            hub.send(&0, item(place)).expect("open");
        }
        let found = reading.lock().next(Waker::noop());
        assert!(matches!(found, Poll::Ready(Some(one)) if one.place == 2));
        for place in 3..=6 {
            hub.send(&0, item(place)).expect("open");
        }
        assert!(matches!(reading.lock().next(Waker::noop()), Poll::Ready(None)));
        assert!(reading.whole().is_err());
    }
}
