//! The events of the app: what is injected as `Send` or `Flow`, and what only a
//! `@listen` method takes; and who sends and reads each.

use v2_studio_format::{Event, Explain, Place};

use super::Made;
use super::nodes::{Graph, feature_name, id, place};
use crate::declare::module_of;
use crate::flows;

/// `feature.Name` of an event: two features may each have an event of one name.
pub(super) fn id_of(made: &Made<'_, '_, '_>, event: &flows::Event) -> String {
    let class = pyo3::Bound::as_any(event.class.bind(made.world.tools.py));
    let feature = made.world.features.of(class, &module_of(class));
    id(feature_name(made, feature).as_deref(), &event.name)
}

/// Notes that `who` sends or reads the event of this id.
pub(super) fn uses(explain: &mut Explain, event: &str, who: &str, sends: bool) {
    let Some(event) = explain.events.iter_mut().find(|one| one.id == event) else {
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

/// The events that are injected.
pub(super) fn declared(made: &Made<'_, '_, '_>, explain: &mut Explain) {
    for event in made.world.flows.types() {
        let class = pyo3::Bound::as_any(event.class.bind(made.world.tools.py));
        explain.events.push(Event {
            id: id_of(made, event),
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

/// A `@listen` method. Stored events are told apart by their name alone. An event
/// that nothing in the app sends or reads as a `Flow` is listed at its listener.
pub(super) fn listener(explain: &mut Explain, name: &str, handler: &str, at: &Place) {
    let durable = |one: &&Event| one.durable && one.id.rsplit('.').next() == Some(name);
    let id = match explain.events.iter().find(durable) {
        Some(event) => event.id.clone(),
        None => {
            explain.events.push(Event {
                id: name.to_owned(),
                durable: true,
                at: at.clone(),
                sent_by: Vec::new(),
                received_by: Vec::new(),
            });
            name.to_owned()
        }
    };
    uses(explain, &id, handler, false);
}
