//! The events of an app, for `engine.events/1` and `vector2 explain`: what is
//! injected as `Send` or `Flow`, and what only a `@listen` method takes. Read
//! once, when the app is made.

use std::sync::atomic::Ordering::Relaxed;

use pyo3::prelude::*;
use v2_loader::Owned;
use v2_schema::{Type, schema_of};

use crate::declare::{Tools, WorkInfo};
use crate::flows::Event;

pub(crate) struct EventInfo {
    pub name: String,
    pub durable: bool,
    /// One channel for all tenants.
    pub shared: bool,
    /// Somebody injects `Send` of it.
    pub sent: bool,
    /// Somebody injects `Flow` of it, or listens.
    pub read: bool,
    /// The JSON Schema of one event, when it can be described.
    pub schema: Option<String>,
}

/// `sent_or_read` are the types of `Send` and `Flow`; `works` adds the events
/// that only a `@listen` method takes.
pub(super) fn of<'a>(
    py: Python<'_>,
    tools: &Tools<'_>,
    sent_or_read: &[std::sync::Arc<Event>],
    works: impl Iterator<Item = &'a WorkInfo>,
) -> Vec<EventInfo> {
    let mut found: Vec<EventInfo> = sent_or_read
        .iter()
        .map(|event| {
            let class = event.class.bind(py);
            // A type that cannot be described is still an event: it has no schema.
            let ty = tools.shape(class.as_any(), &event.name).ok().map(|shape| shape.checked().0);
            EventInfo {
                name: event.name.clone(),
                durable: event.durable.is_some(),
                shared: event.settings.shared,
                sent: event.sent.load(Relaxed),
                read: event.read.load(Relaxed),
                schema: ty.as_ref().map(schema_of),
            }
        })
        .collect();
    for work in works.filter(|work| work.module == "events") {
        let option = |key: &str| {
            work.options.iter().find_map(|(name, value)| match value {
                Owned::Text(text) if name == key => Some(text.as_str()),
                _ => None,
            })
        };
        let Some(name) = option("event") else {
            continue;
        };
        if let Some(known) = found.iter_mut().find(|one| one.name == name) {
            known.read = true;
            continue;
        }
        let ty = match (&work.input, option("param")) {
            (Type::Object(fields), Some(param)) => fields.iter().find(|field| *field.name == *param),
            _ => None,
        };
        found.push(EventInfo {
            name: name.to_owned(),
            // Only a durable event can be listened to.
            durable: true,
            shared: false,
            sent: false,
            read: true,
            schema: ty.map(|field| schema_of(&field.ty)),
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The rows of `engine.events/1`: `[name, durable, shared, sent, read, schema]`.
pub(super) fn rows(events: &[EventInfo]) -> Vec<Owned> {
    events
        .iter()
        .map(|event| {
            Owned::List(vec![
                Owned::Text(event.name.clone()),
                Owned::Bool(event.durable),
                Owned::Bool(event.shared),
                Owned::Bool(event.sent),
                Owned::Bool(event.read),
                event.schema.clone().map_or(Owned::Null, Owned::Text),
            ])
        })
        .collect()
}
