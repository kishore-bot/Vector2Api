//! The events of the app: what is injected as `Send` or `Flow`, and what only a
//! `@listen` method takes; and who sends and reads each.

use v2_studio_format::{Event, Explain, Place};

use super::Made;
use super::nodes::{Graph, feature_name, id, place};
use crate::declare::module_of;

/// The entry of an event by its name; an id is `feature.Name`.
fn find<'a>(explain: &'a mut Explain, name: &str) -> Option<&'a mut Event> {
    explain.events.iter_mut().find(|event| event.id.rsplit('.').next() == Some(name))
}

/// Notes that `who` sends or reads an event.
pub(super) fn uses(explain: &mut Explain, name: &str, who: &str, sends: bool) {
    let Some(event) = find(explain, name) else {
        return;
    };
    let list = match sends {
        true => &mut event.sent_by,
        false => &mut event.received_by,
    };
    if !list.iter().any(|one| one == who) {
        list.push(who.to_owned());
    }
}

/// The id of an event, for the list of a route.
pub(super) fn id_of(explain: &mut Explain, name: String) -> String {
    find(explain, &name).map_or(name, |event| event.id.clone())
}

/// The events that are injected.
pub(super) fn declared(made: &Made<'_, '_, '_>, explain: &mut Explain) {
    let py = made.world.tools.py;
    for event in made.world.flows.types() {
        let class = pyo3::Bound::as_any(event.class.bind(py));
        let feature = made.world.features.of(class, &module_of(class));
        explain.events.push(Event {
            id: id(feature_name(made, feature).as_deref(), &event.name),
            durable: event.durable.is_some(),
            at: place(made, class).unwrap_or_default(),
            sent_by: Vec::new(),
            received_by: Vec::new(),
        });
    }
}

/// The units that hold the `Send` or `Flow` of an event.
pub(super) fn units(graph: &Graph<'_>, explain: &mut Explain) {
    for node in &graph.nodes {
        if node.role.is_none() {
            continue;
        }
        for (_, to) in &node.uses {
            if let Some((name, sends)) = &graph.nodes[*to].event {
                uses(explain, name, &node.id, *sends);
            }
        }
    }
}

/// A `@listen` method. An event that nothing in the app sends or reads as a
/// `Flow` is listed at its listener.
pub(super) fn listener(explain: &mut Explain, name: &str, handler: &str, at: &Place) {
    if find(explain, name).is_none() {
        explain.events.push(Event {
            id: name.to_owned(),
            durable: true,
            at: at.clone(),
            sent_by: Vec::new(),
            received_by: Vec::new(),
        });
    }
    uses(explain, name, handler, false);
}
