//! `tags`, the groups of the operations, and `webhooks`, what the app sends to
//! other servers.

use serde_json::{Map, Value, json};

use crate::route::Route;

/// One entry per tag, in the order in which the app declares its units.
pub(crate) fn tags(routes: &[Route]) -> Vec<Value> {
    let mut declared: Vec<&Route> = routes.iter().collect();
    declared.sort_by_key(|route| route.number);
    let mut tags: Vec<(&str, &str)> = Vec::new();
    for route in declared {
        match tags.iter_mut().find(|(name, _)| *name == route.tag) {
            Some((_, about)) if about.is_empty() => *about = &route.about,
            Some(_) => {}
            None => tags.push((&route.tag, &route.about)),
        }
    }
    let entry = |(name, about): (&str, &str)| match about.is_empty() {
        true => json!({"name": name}),
        false => json!({"name": name, "description": about}),
    };
    tags.into_iter().map(entry).collect()
}

fn header(name: &str, about: &str) -> Value {
    json!({"name": name, "in": "header", "required": true, "description": about, "schema": {"type": "string"}})
}

/// The call that an endpoint of `webhooks.add` gets for one event.
fn call(event: &str, about: &str, data: Value) -> Value {
    let body = json!({"type": "object", "required": ["type", "timestamp", "data"], "properties": {
        "type": {"type": "string", "const": event},
        "timestamp": {"type": "string", "format": "date-time"},
        "data": data}});
    json!({"post": {
        "summary": if about.is_empty() { event } else { about },
        "description": "Signed as Standard Webhooks: check `webhook-signature` with the secret of the endpoint. \
                        The same `webhook-id` comes again on every try.",
        "security": [],
        "parameters": [
            header("webhook-id", "The id of the event."),
            header("webhook-timestamp", "Unix time of this try, in seconds."),
            header("webhook-signature", "`v1,` and the HMAC-SHA256 of `id.timestamp.body` in base64."),
        ],
        "requestBody": {"required": true, "content": {"application/json": {"schema": body}}},
        "responses": {
            "2XX": {"description": "Received."},
            "410": {"description": "No more calls: the endpoint is switched off."},
            "default": {"description": "The call is tried again later."},
        },
    }})
}

/// `webhooks` of the document, and the schemas of the data in `schemas`. Two
/// classes under one name give `anyOf` of both.
pub(crate) fn webhooks(routes: &[Route], schemas: &mut Map<String, Value>) -> Map<String, Value> {
    let mut events: Vec<(&str, &str, Vec<&Value>)> = Vec::new();
    for sent in routes.iter().flat_map(|route| &route.webhooks) {
        match events.iter_mut().find(|(name, ..)| *name == sent.name) {
            Some((.., shapes)) if !shapes.contains(&&sent.schema) => shapes.push(&sent.schema),
            Some(_) => {}
            None => events.push((&sent.name, &sent.about, vec![&sent.schema])),
        }
    }
    let made = |(name, about, shapes): (&str, &str, Vec<&Value>)| {
        let schema = match shapes.as_slice() {
            [one] => (*one).clone(),
            all => json!({"anyOf": all}),
        };
        let component = format!("Event.{name}");
        let data = json!({"$ref": format!("#/components/schemas/{component}")});
        schemas.insert(component, schema);
        (name.to_owned(), call(name, about, data))
    };
    events.into_iter().map(made).collect()
}
