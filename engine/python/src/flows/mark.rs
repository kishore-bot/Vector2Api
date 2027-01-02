//! Reads `@event` on a class. Its fields are checked like an answer.

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyType;

use super::event::{Durable, Event, Settings};
use crate::bridge::promise::Promise;
use crate::declare::{Tools, own, travel, type_name};
use crate::errors::stop;

const EVENT: &str = "__vector2_event__";
/// The most old events that a new reader can ask for.
const KEEP: i64 = 1000;

pub(super) fn read<'py>(
    tools: &Tools<'py>,
    class: &Bound<'py, PyAny>,
    place: &str,
    // The module `events` is in use.
    stored: bool,
) -> PyResult<Arc<Event>> {
    let name = type_name(class);
    let Some(mark) = own(class, EVENT)? else {
        stop!("{place}: {name} is not an event. Write @event above the class.");
    };
    let durable = mark.getattr("durable")?.is_truthy()?;
    if durable && !stored {
        stop!(
            "@event(durable=True) on {name} needs the module events, which is not in use. Run: \
             vector2 install events"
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
    let key: Option<String> = mark.getattr("key")?.extract()?;
    let durable = match durable {
        false if key.is_some() => stop!("@event(key=...) on {name} is for durable=True events. Remove key."),
        false => None,
        true => {
            if settings.keep > 0 || settings.latest || settings.local {
                stop!(
                    "@event(durable=True) on {name}: remove keep, latest and local. Stored events are \
                     kept by [events] keep, and reach every worker."
                );
            }
            if let Some(key) = &key {
                let fields = tools.dataclasses.call_method1("fields", (class,))?;
                let mut found = false;
                for field in fields.try_iter()? {
                    found |= field?.getattr("name")?.extract::<String>()? == *key;
                }
                if !found {
                    stop!("@event(key=\"{key}\") on {name}: it has no field of this name");
                }
            }
            let (input, builder) = travel(tools, class, &format!("the event {name}"))?;
            Some(Durable { key, input, builder })
        }
    };
    let promise = Promise::of(tools, class, &format!("the event {name}"))?;
    let class = class.cast::<PyType>()?.clone().unbind();
    Ok(Arc::new(Event::new(name, class, promise, settings, durable)))
}
