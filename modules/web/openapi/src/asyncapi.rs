//! AsyncAPI 3.1 export of the events the engine knows without opening a database.

use serde_json::{Map, Value, json};
use v2_sdk::Val;

use crate::schema;
use crate::settings::Config;

const MAX_EVENTS: usize = 512;
const MAX_SCHEMA: usize = 64 * 1024;
const MAX_TOTAL_SCHEMA: usize = 1024 * 1024;
const CLOUDEVENT: &str = "application/cloudevents+json";
const DRAFT_07: &str = "application/schema+json;version=draft-07";

pub(crate) struct Event<'a> {
    name: &'a str,
    durable: bool,
    shared: bool,
    sent: bool,
    read: bool,
    payload: Value,
}

pub(crate) fn events(answer: &Val) -> Result<Vec<Event<'_>>, &'static str> {
    let Val::List(rows) = answer else { return Err("the engine returned no event list") };
    if rows.len() > MAX_EVENTS {
        return Err("the event list exceeds the AsyncAPI export limit");
    }
    let mut found = Vec::with_capacity(rows.len());
    let mut total = 0;
    for row in rows {
        let Val::List(items) = row else { return Err("the engine returned an invalid event") };
        let [Val::Text(name), Val::Bool(durable), Val::Bool(shared), Val::Bool(sent), Val::Bool(read), schema] = items.as_slice() else {
            return Err("the engine returned an invalid event");
        };
        if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
            return Err("the engine returned an invalid event name");
        }
        let payload = match schema {
            Val::Text(schema) if schema.len() <= MAX_SCHEMA => {
                total += schema.len();
                if total > MAX_TOTAL_SCHEMA {
                    return Err("the event schemas exceed the AsyncAPI export limit");
                }
                let payload: Value = serde_json::from_str(schema).map_err(|_| "the engine returned an invalid event schema")?;
                if !payload.is_object() {
                    return Err("the engine returned an invalid event schema");
                }
                draft_07(schema::clean(payload))
            }
            Val::Null => Value::Bool(true),
            _ => return Err("the engine returned an invalid or oversized event schema"),
        };
        found.push(Event { name, durable: *durable, shared: *shared, sent: *sent, read: *read, payload });
    }
    found.sort_by_key(|event| event.name);
    if found.windows(2).any(|pair| pair[0].name == pair[1].name) {
        return Err("two events have the same name");
    }
    Ok(found)
}

fn draft_07(mut value: Value) -> Value {
    let Value::Object(map) = &mut value else { return value };
    if let Some(Value::Array(prefix)) = map.remove("prefixItems") {
        let additional = map.remove("items").unwrap_or(Value::Bool(true));
        let prefix: Vec<_> = prefix.into_iter().map(|schema| draft_07(schema::clean(schema))).collect();
        map.insert("items".into(), json!(prefix));
        map.insert("additionalItems".into(), draft_07(additional));
    } else if let Some(items) = map.get_mut("items") {
        *items = draft_07(items.take());
    }
    if let Some(Value::Object(properties)) = map.get_mut("properties") {
        for member in properties.values_mut() {
            *member = draft_07(member.take());
        }
    }
    if let Some(Value::Array(choices)) = map.get_mut("anyOf") {
        for member in choices {
            *member = draft_07(member.take());
        }
    }
    value
}

fn envelope(name: &str, data: Value) -> Value {
    json!({
        "type": "object",
        "required": ["specversion", "id", "source", "type", "datacontenttype", "time", "data"],
        "properties": {
            "specversion": {"const":"1.0"},
            "id": {"type":"string","minLength":1},
            "source": {"type":"string","format":"uri-reference"},
            "type": {"const":name},
            "datacontenttype": {"const":"application/json"},
            "time": {"type":"string","format":"date-time"},
            "data": data
        }
    })
}

pub(crate) fn make(config: &Config, events: Vec<Event<'_>>) -> Value {
    let mut channels = Map::new();
    let mut operations = Map::new();
    let mut messages = Map::new();
    for (at, event) in events.into_iter().enumerate() {
        let id = format!("event-{}", at + 1);
        let (content, payload) = if event.durable {
            (CLOUDEVENT, envelope(event.name, event.payload))
        } else {
            ("application/json", event.payload)
        };
        messages.insert(id.clone(), json!({
            "name": event.name, "contentType": content,
            "payload": {"schemaFormat": DRAFT_07, "schema": payload}
        }));
        // The application declares events, not the broker addresses of their deployments.
        channels.insert(id.clone(), json!({
            "address": null, "title": event.name, "x-vector2-durable": event.durable,
            "x-vector2-shared": event.shared,
            "messages": { (id.clone()): {"$ref": format!("#/components/messages/{id}")} }
        }));
        for (use_it, action) in [(event.sent, "send"), (event.read, "receive")] {
            if use_it {
                operations.insert(format!("{action}-{id}"), json!({
                    "action": action, "channel": {"$ref": format!("#/channels/{id}")},
                    "messages": [{"$ref": format!("#/channels/{id}/messages/{id}")}]
                }));
            }
        }
    }
    json!({
        "asyncapi": "3.1.0", "info": {"title": config.title, "version": config.version},
        "channels": channels, "operations": operations, "components": {"messages": messages}
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_durable_event_uses_a_cloudevent_and_draft_07_tuples() {
        let schema = r#"{"type":"array","prefixItems":[{"type":"integer","default":5}],"items":false,"minItems":1,"maxItems":1}"#;
        let rows = Val::list([Val::list([
            Val::from("Orders.Paid"), Val::Bool(true), Val::Bool(false),
            Val::Bool(true), Val::Bool(true), Val::from(schema),
        ])]);
        let config = Config::from_pairs(Vec::new()).expect("configuration");
        let document = make(&config, events(&rows).expect("events"));
        assert_eq!(document["asyncapi"], "3.1.0");
        assert_eq!(document["operations"]["receive-event-1"]["messages"][0]["$ref"], "#/channels/event-1/messages/event-1");
        assert_eq!(document["channels"]["event-1"]["messages"]["event-1"]["$ref"], "#/components/messages/event-1");
        let message = &document["components"]["messages"]["event-1"];
        assert_eq!(message["contentType"], CLOUDEVENT);
        let data = &message["payload"]["schema"]["properties"]["data"];
        assert_eq!(data["items"][0]["type"], "integer");
        assert_eq!(data["additionalItems"], false);
        assert!(data.get("prefixItems").is_none());
        assert!(data["items"][0].get("default").is_none());
    }

    #[test]
    fn tuples_inside_objects_lists_and_unions_are_draft_07_too() {
        let pair = json!({"type":"array","prefixItems":[{"type":"integer"}],"items":false});
        let schema = json!({"type":"object","properties":{
            "one": pair, "many": {"type":"array","items": pair},
            "maybe": {"anyOf":[pair, {"type":"null"}]},
            "deep": {"type":"array","prefixItems":[pair],"items":false}
        }});
        let made = draft_07(schema).to_string();
        assert!(!made.contains("prefixItems"), "{made}");
        assert_eq!(made.matches("additionalItems").count(), 5, "{made}");
    }

    #[test]
    fn an_app_without_any_events_exports_an_empty_document() {
        let config = Config::from_pairs(Vec::new()).expect("configuration");
        let document = make(&config, Vec::new());
        assert_eq!(document["channels"], json!({}));
        assert_eq!(document["operations"], json!({}));
        assert_eq!(document["components"]["messages"], json!({}));
    }
}
