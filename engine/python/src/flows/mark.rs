//! Reads `@event` on a class. Its fields are checked like an answer.

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyType;

use super::event::{Event, Settings};
use crate::declare::{Tools, own, type_name};
use crate::errors::stop;

const EVENT: &str = "__vector2_event__";
/// The most old events that a new reader can ask for.
const KEEP: i64 = 1000;

pub(super) fn read<'py>(
    tools: &Tools<'py>,
    class: &Bound<'py, PyAny>,
    place: &str,
) -> PyResult<Arc<Event>> {
    let name = type_name(class);
    let Some(mark) = own(class, EVENT)? else {
        stop!("{place}: {name} is not an event. Write @event above the class.");
    };
    if mark.getattr("durable")?.is_truthy()? {
        stop!(
            "@event(durable=True) on {name} needs the module events, which does not exist yet. \
             Remove durable=True."
        );
    }
    if !tools.is_dataclass(class)? {
        stop!("the event {name} must be a dataclass. Write @dataclass under @event.");
    }
    tools.check_value(class, &format!("the event {name}"))?;
    let keep: i64 = mark.getattr("keep")?.extract()?;
    if !(0..=KEEP).contains(&keep) {
        stop!("@event(keep={keep}) on {name}: keep is between 0 and {KEEP}");
    }
    let settings = Settings {
        keep: keep as usize,
        latest: mark.getattr("latest")?.is_truthy()?,
        shared: mark.getattr("shared")?.is_truthy()?,
        local: mark.getattr("local")?.is_truthy()?,
    };
    let class = class.cast::<PyType>()?.clone().unbind();
    Ok(Arc::new(Event::new(name, class, settings)))
}
