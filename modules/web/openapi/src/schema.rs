//! JSON Schemas of the engine, made ready to be shown: no default, no dialect line.

use serde_json::{Map, Value, json};

/// Removes `default`, `examples`, `example` and `$schema` from a schema and from
/// every schema inside it. A property that has such a name stays.
pub(crate) fn clean(mut schema: Value) -> Value {
    let Value::Object(map) = &mut schema else { return schema };
    for key in ["$schema", "default", "examples", "example"] {
        map.remove(key);
    }
    for (key, inner) in map.iter_mut() {
        match (key.as_str(), inner) {
            ("properties", Value::Object(properties)) => {
                for property in properties.values_mut() {
                    *property = clean(property.take());
                }
            }
            ("items" | "additionalProperties", inner) => *inner = clean(inner.take()),
            ("anyOf" | "oneOf" | "allOf", Value::Array(members)) => {
                for member in members {
                    *member = clean(member.take());
                }
            }
            _ => {}
        }
    }
    schema
}

/// An empty value of the shape, to start a request from. Never a real value.
pub(crate) fn sample(schema: &Value) -> Value {
    if let Some(first) = schema["enum"].as_array().and_then(|values| values.first()) {
        return first.clone();
    }
    if let Some(members) = schema["anyOf"].as_array() {
        return members.first().map_or(Value::Null, sample);
    }
    match schema["type"].as_str() {
        Some("boolean") => json!(false),
        Some("integer" | "number") => schema.get("minimum").cloned().unwrap_or_else(|| json!(0)),
        Some("string") => match schema["format"].as_str() {
            Some("date") => json!("2026-01-01"),
            Some("date-time") => json!("2026-01-01T00:00:00Z"),
            Some("time-local") => json!("12:00:00"),
            Some("iso8601-duration") => json!("PT1H"),
            Some("uuid") => json!("00000000-0000-4000-8000-000000000000"),
            _ => json!(""),
        },
        Some("array") => Value::Array(vec![sample(&schema["items"])]),
        Some("object") => {
            let required = schema["required"].as_array().cloned().unwrap_or_default();
            let mut object = Map::new();
            for name in required.iter().filter_map(Value::as_str) {
                object.insert(name.to_owned(), sample(&schema["properties"][name]));
            }
            Value::Object(object)
        }
        _ => Value::Null,
    }
}
