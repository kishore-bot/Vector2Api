//! `Send[T]` and `Flow[T]` as types of the graph. Each pair of the two and `T`
//! gets a class of its own that only stands for it, so the graph treats it as
//! any other type. Its value is one object for the whole app.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple, PyType};

use super::event::{Event, Events};
use super::send::DurableSender;
use super::{Flow, Sender, mark};
use crate::declare::{Tools, type_name};
use crate::errors::stop;

/// The event types that the app asked for so far.
#[derive(Default)]
pub(crate) struct FlowTypes<'py> {
    /// By the address of the event class.
    events: HashMap<usize, Arc<Event>>,
    order: Vec<Arc<Event>>,
    /// The stand-in class by (is `Send`, event class).
    classes: HashMap<(bool, usize), Bound<'py, PyAny>>,
    /// The object by the address of the stand-in class.
    values: HashMap<usize, Bound<'py, PyAny>>,
    /// The module `events` is in use.
    pub stored: bool,
    /// Where a `@stream` passes a `Flow` of a dataclass that is no event, so it
    /// must be what a `@state` answers: the place and the class.
    pub passed: Vec<(String, Py<PyAny>)>,
    /// The class of each durable event by its name: the name is what is stored.
    names: HashMap<String, usize>,
}

impl<'py> FlowTypes<'py> {
    /// The stand-in class of a hint `Send[T]` or `Flow[T]`. None: another hint.
    pub fn class_of(
        &mut self,
        tools: &Tools<'py>,
        hint: &Bound<'py, PyAny>,
        place: &str,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let py = tools.py;
        let (send, flow) = (py.get_type::<Sender>(), py.get_type::<Flow>());
        if hint.is(&send) || hint.is(&flow) {
            let name = type_name(hint);
            stop!("{place} must say what travels, such as {name}[OrderPlaced]");
        }
        let Some(origin) = tools.origin(hint)? else {
            return Ok(None);
        };
        let sends = origin.is(&send);
        if !sends && !origin.is(&flow) {
            return Ok(None);
        }
        let item = tools.args(hint)?.remove(0);
        let key = (sends, item.as_ptr() as usize);
        if let Some(class) = self.classes.get(&key) {
            return Ok(Some(class.clone()));
        }
        let event = match self.events.get(&key.1) {
            Some(event) => event.clone(),
            None => {
                let event = mark::read(tools, &item, place, self.stored)?;
                if event.durable.is_some() {
                    self.one_name(&event.name, key.1)?;
                }
                self.events.insert(key.1, event.clone());
                self.order.push(event.clone());
                event
            }
        };
        let word = if sends { "Send" } else { "Flow" };
        let value = match sends {
            true => {
                event.sent.store(true, Relaxed);
                match event.durable {
                    Some(_) => Bound::new(py, DurableSender::new(event.clone()))?.into_any(),
                    None => Bound::new(py, Sender::new(event.clone()))?.into_any(),
                }
            }
            false => {
                event.read.store(true, Relaxed);
                let flow = Bound::new(py, Flow::new(event.clone()))?.into_any();
                if event.durable.is_some() {
                    // The part of Python that feeds the live readers.
                    let live = py.import("vector2.events._live")?;
                    live.call_method1("watch", (&event.name, &flow))?;
                }
                flow
            }
        };
        let members = PyDict::new(py);
        members.set_item("__module__", "vector2._flows")?;
        let class = py
            .get_type::<PyType>()
            .call1((format!("{word}[{}]", event.name), PyTuple::empty(py), members))?;
        self.values.insert(class.as_ptr() as usize, value);
        self.classes.insert(key, class.clone());
        Ok(Some(class))
    }

    /// Two durable events of one name would read each other's stored events.
    pub fn one_name(&mut self, name: &str, class: usize) -> PyResult<()> {
        if *self.names.entry(name.to_owned()).or_insert(class) != class {
            stop!("two durable events are named {name}. Stored events are told apart by this name: give one another.");
        }
        Ok(())
    }

    /// The object of a stand-in class.
    pub fn value(&self, class: &Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>> {
        self.values.get(&(class.as_ptr() as usize)).cloned()
    }

    /// The event behind an object that a handler got for `Send` or `Flow`, and
    /// whether it sends.
    pub fn event_of(&self, value: &Bound<'py, PyAny>) -> Option<(String, bool)> {
        let found = self.classes.iter().find(|(_, class)| {
            let made = self.values.get(&(class.as_ptr() as usize));
            made.is_some_and(|made| made.is(value))
        });
        let ((sends, item), _) = found?;
        Some((self.events.get(item)?.name.clone(), *sends))
    }

    /// The event types that the app injects as `Send` or `Flow`.
    pub fn types(&self) -> &[Arc<Event>] {
        &self.order
    }

    /// None: the app injects neither, and pays nothing.
    pub fn finish(&self) -> Option<Arc<Events>> {
        (!self.order.is_empty()).then(|| Arc::new(Events(self.order.clone())))
    }
}

/// For a `@stream` that returns a flow: `T` of `Flow[T]`, when `hint` is one.
pub(crate) fn passed_type<'py>(
    tools: &Tools<'py>,
    hint: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    let flow = tools.py.get_type::<Flow>();
    match tools.origin(hint)? {
        Some(origin) if origin.is(&flow) => Ok(Some(tools.args(hint)?.remove(0))),
        _ => Ok(None),
    }
}
