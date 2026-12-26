//! What `Send[T]` is in the app: `await self.placed(OrderPlaced(1))`.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use pyo3::exceptions::{PyRuntimeError, PyStopIteration, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::PyType;

use super::event::{Event, ITEM_MAX, Item, Key};
use super::scope::{self, Scope};
use crate::bridge::encode::Encoder;
use crate::declare::type_name;

/// Sends an event to everybody who reads its type, for the tenant of the
/// request. In a command the events leave after its commit.
#[pyclass(frozen, name = "Send", module = "vector2")]
pub(crate) struct Sender {
    event: Arc<Event>,
    encoder: Encoder,
}

impl Sender {
    pub(super) fn new(event: Arc<Event>) -> Self {
        Self {
            event,
            encoder: Encoder::default(),
        }
    }
}

/// The channel of the tenant of `scope`, for a send or a reader.
pub(super) fn key(event: &Event, scope: Option<&Bound<'_, Scope>>, what: &str) -> PyResult<Key> {
    if event.settings.shared {
        return Ok(None);
    }
    match scope.and_then(|scope| scope.get().tenant.clone()) {
        Some(tenant) => Ok(Some(tenant)),
        None => Err(PyRuntimeError::new_err(format!(
            "{what}[{}] needs a tenant, and there is none here (a public route, background work or \
             a start hook). Do it in a request of a known caller, or write @event(shared=True) if \
             the event belongs to no tenant.",
            event.name
        ))),
    }
}

#[pymethods]
impl Sender {
    fn __call__(&self, item: &Bound<'_, PyAny>) -> PyResult<Sent> {
        let py = item.py();
        let event = &self.event;
        if !item.get_type().is(event.class.bind(py)) {
            return Err(PyTypeError::new_err(format!(
                "Send[{}] sends a {0}, not a {}",
                event.name,
                type_name(item.get_type().as_any())
            )));
        }
        let scope = scope::current(py)?;
        if scope.as_ref().is_some_and(|scope| scope.get().reads_only) {
            return Err(PyRuntimeError::new_err(format!(
                "a query cannot send {}: it only reads, and it may be shared or repeated. Send it \
                 from a @command.",
                event.name
            )));
        }
        let key = key(event, scope.as_ref(), "Send")?;
        // No reader is ever wired: nothing to make.
        if !event.read.load(Relaxed) {
            return Ok(Sent);
        }
        let holds = scope.as_ref().is_some_and(|scope| scope.get().holds());
        if !holds && !event.channels().wanted(&key) {
            return Ok(Sent);
        }
        let json = self.encoder.encode(item)?;
        if json.len() > ITEM_MAX {
            return Err(PyRuntimeError::new_err(format!(
                "one {} has {} bytes as JSON and may have {ITEM_MAX}: send an id, and let the \
                 reader load the rest",
                event.name,
                json.len()
            )));
        }
        let mut item = Item {
            object: item.clone().unbind(),
            json: json.into(),
        };
        let mut key = key;
        if let Some(scope) = &scope {
            match scope.get().keep(event, key, item)? {
                Some(back) => (key, item) = back,
                None => return Ok(Sent),
            }
        }
        match event.channels().send(&key, item) {
            Ok(()) | Err(v2_flow::Refused::Closed) => Ok(Sent),
            Err(error) => Err(PyRuntimeError::new_err(format!(
                "{} was not sent: {error}",
                event.name
            ))),
        }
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

/// What a send gives: it is done, so awaiting it does not wait. Not awaiting it
/// is fine too.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Sent;

#[pymethods]
impl Sent {
    fn __await__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __iter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __next__(&self) -> PyResult<()> {
        Err(PyStopIteration::new_err(()))
    }
}
