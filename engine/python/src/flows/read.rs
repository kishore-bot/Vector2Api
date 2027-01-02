//! What `Flow[T]` is in the app.
//!
//! The injected object belongs to all tenants and holds no reader. `aiter` of it
//! makes a reader for the tenant of the request (`reading.rs`).

use std::collections::VecDeque;
use std::sync::Arc;

use pyo3::exceptions::{PyRuntimeError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_flow::{Reader, Refused};
use v2_schema::parse_json;

use super::answer::Taken;
use super::derived::{self, FlowOf};
use super::event::{Event, Item, Why};
use super::module::ModuleFlow;
use super::reading::{FlowReading, Of};
use super::scope;
use super::send::key;
use crate::bridge::promise::Promise;
use crate::host::Asker;

/// The most events that one look takes out of the channel.
pub(super) const BLOCK: usize = 64;

/// The events of one type, of the tenant who reads them.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Flow {
    pub(super) event: Arc<Event>,
}

impl Flow {
    pub(super) fn new(event: Arc<Event>) -> Self {
        Self { event }
    }

    /// A new reader for the tenant here. None: the app stops.
    pub(super) fn join(&self, py: Python<'_>) -> PyResult<Option<Reader<Item, Why>>> {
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

    fn __aiter__(&self, py: Python<'_>) -> PyResult<FlowReading> {
        let of = Of::Event(self.event.clone());
        Ok(FlowReading::new(self.join(py)?, self.event.durable.is_some(), Some(of)))
    }

    /// For a durable type: a reader that goes on after the event with this id
    /// (the `Last-Event-ID` of a client). Awaiting it reads what came since;
    /// without an id it starts now.
    #[pyo3(signature = (last = None))]
    fn after<'py>(slf: &Bound<'py, Self>, last: Option<&str>) -> PyResult<Bound<'py, PyAny>> {
        let (py, this) = (slf.py(), slf.get());
        if this.event.durable.is_none() {
            return Err(PyTypeError::new_err(format!(
                "Flow[{0}].after is for stored events: write @event(durable=True) on {0}",
                this.event.name
            )));
        }
        // Joined before the stored events are read, so none falls between.
        let of = Of::Event(this.event.clone());
        let reading = Bound::new(py, FlowReading::new(this.join(py)?, true, Some(of)))?;
        py.import("vector2.events._live")?.call_method1(
            "after",
            (reading, slf, last),
        )
    }

    /// The name and whether it belongs to no tenant, for the module.
    #[getter]
    fn _event(&self) -> (&str, bool) {
        (&self.event.name, self.event.settings.shared)
    }

    /// One stored event that the module gave a place, for the readers here.
    fn _feed(&self, py: Python<'_>, tenant: &str, place: i64, id: &str, data: &[u8]) -> PyResult<()> {
        let event = &self.event;
        let key = match event.settings.shared {
            true => None,
            false if tenant.is_empty() => return Ok(()),
            false => Some(Arc::from(tenant)),
        };
        let channels = event.channels();
        if !channels.wanted(&key) {
            return Ok(());
        }
        let item = stored(py, event, place, id, data)?;
        // A stop closed the channels: there is nobody to tell.
        match channels.send(&key, item) {
            Ok(()) | Err(Refused::Closed) => Ok(()),
            Err(error) => Err(PyRuntimeError::new_err(format!("{}: {error}", event.name))),
        }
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

/// A stored event as an item. One that no longer fits the type has no object: a
/// client still gets its JSON, a reader in Python skips it.
pub(super) fn stored(py: Python<'_>, event: &Event, place: i64, id: &str, data: &[u8]) -> PyResult<Item> {
    let durable = event.durable.as_ref();
    let durable = durable.ok_or_else(|| PyRuntimeError::new_err("not a durable event"))?;
    let object = parse_json(&durable.input, data)
        .ok()
        .and_then(|parsed| durable.builder.data(py, &parsed).ok())
        .map(Bound::unbind);
    Ok(Item {
        object,
        json: bytes::Bytes::copy_from_slice(data),
        place,
        id: Some(id.into()),
    })
}

/// What a `@stream` returned, for the answer: a flow gets its reader now, a
/// reader gives up what it has.
pub(crate) fn take(value: &Bound<'_, PyAny>, asker: Option<&Asker>, wanted: Option<&Promise>) -> PyResult<Taken> {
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
        declared(value.py(), flow.get().event.promise.as_ref(), wanted)?;
        let reader = flow.get().join(value.py())?;
        let durable = flow.get().event.durable.is_some();
        return Ok(Taken::new(VecDeque::new(), reader, 0, durable));
    }
    if value.cast::<FlowOf>().is_ok() {
        return Err(PyTypeError::new_err(
            "a session cannot follow a flow with an operator, which runs Python for each item. Loop over it: \
             `async for item in flow: await session.send(item)`",
        ));
    }
    let Ok(reading) = value.cast::<FlowReading>() else {
        return Err(PyTypeError::new_err(format!(
            "a flow of a @stream or of session.follow must be an injected flow, a reader or a flow of a module, not a {}",
            value.get_type().name()?
        )));
    };
    declared(value.py(), reading.get().of.as_ref().and_then(Of::promise), wanted)?;
    let mut state = reading.get().lock();
    let reader = state.reader.take();
    let ready = std::mem::take(&mut state.ready);
    Ok(Taken::new(ready, reader, state.past, state.durable))
}

/// The items go out as they were written, so what they were written as must be
/// within what the route or the session declares. Flows of modules hold no objects.
fn declared(py: Python<'_>, made: Option<&Promise>, wanted: Option<&Promise>) -> PyResult<()> {
    let Some(wanted) = wanted else { return Ok(()) };
    if made.is_some_and(|made| made.fits(py, wanted)) {
        return Ok(());
    }
    let (made, wanted) = (made.map_or_else(|| "another type".into(), |made| made.name(py)), wanted.name(py));
    Err(PyTypeError::new_err(format!(
        "a flow of {made} cannot go where {wanted} is declared. Give a flow of {wanted}, or loop over it and send \
         what is declared."
    )))
}
