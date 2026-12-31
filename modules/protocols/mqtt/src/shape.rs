//! The type of the message, from the JSON Schema that the engine gives for the
//! method. Fields that the type does not name are left out, because a sender
//! adds fields at any time, and the engine refuses them. The same rules as of
//! `@webhook` (`webhooks/src/incoming/shape.rs`).
//!
//! `format` and `pattern` of a text are not checked here: the engine checks them
//! when the method runs.

use serde_json::{Map, Value};

/// Every keyword that the engine writes. Another one stops the start, so that no
/// rule is skipped without anyone knowing.
const KNOWN: [&str; 18] = [
    "$schema", "type", "properties", "required", "additionalProperties", "items", "minItems", "maxItems",
    "minimum", "maximum", "minLength", "maxLength", "format", "pattern", "enum", "anyOf", "contentEncoding",
    // Says the limits of a time span in words; the engine checks them when the method runs.
    "description",
];

pub(crate) fn known(schema: &Value) -> Result<(), String> {
    let Value::Object(node) = schema else { return Err("a part of the type has no form".into()) };
    if let Some(key) = node.keys().find(|key| !KNOWN.contains(&key.as_str())) {
        return Err(format!("the type has a rule that mqtt cannot check ({key}). Use a simpler type"));
    }
    let members = node.get("anyOf").and_then(Value::as_array).into_iter().flatten();
    let properties = node.get("properties").and_then(Value::as_object).into_iter().flat_map(Map::values);
    members.chain(properties).chain(node.get("items")).try_for_each(known)
}

/// `value` with only what the type names, or what does not fit and where.
pub(crate) fn fit(schema: &Value, value: Value, at: &str) -> Result<Value, String> {
    let wrong = |what: &str| {
        let place = if at.is_empty() { "the message" } else { at };
        Err(format!("{place}: {what}"))
    };
    if let Some(members) = schema.get("anyOf").and_then(Value::as_array) {
        let member = members.iter().find(|member| takes(member, &value));
        return match member {
            Some(member) => fit(member, value, at),
            None => wrong("has another type"),
        };
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array) {
        return if choices.contains(&value) { Ok(value) } else { wrong("is not one of the allowed values") };
    }
    let bound = |name: &str| schema.get(name).and_then(Value::as_f64);
    let size = |name: &str| schema.get(name).and_then(Value::as_u64);
    let outside = |length: usize, low: &str, high: &str| {
        size(low).is_some_and(|low| (length as u64) < low) || size(high).is_some_and(|high| (length as u64) > high)
    };
    if !takes(schema, &value) {
        return wrong("has another type");
    }
    match value {
        Value::Number(ref number) => {
            let found = number.as_f64().unwrap_or(f64::NAN);
            let out = bound("minimum").is_some_and(|low| found < low) || bound("maximum").is_some_and(|high| found > high);
            if out { wrong("is out of range") } else { Ok(value) }
        }
        Value::String(ref text) => {
            if outside(text.chars().count(), "minLength", "maxLength") { wrong("has a wrong length") } else { Ok(value) }
        }
        Value::Array(items) => {
            if outside(items.len(), "minItems", "maxItems") {
                return wrong("has a wrong number of items");
            }
            let Some(item) = schema.get("items") else { return wrong("has another type") };
            let items = items.into_iter().enumerate();
            let items = items.map(|(number, one)| fit(item, one, &format!("{at}[{number}]")));
            items.collect::<Result<_, _>>().map(Value::Array)
        }
        Value::Object(mut fields) => {
            let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
                return wrong("has another type");
            };
            let required = schema.get("required").and_then(Value::as_array);
            let mut kept = Map::new();
            for (name, of) in properties {
                let place = if at.is_empty() { name.clone() } else { format!("{at}.{name}") };
                match fields.remove(name) {
                    Some(found) => drop(kept.insert(name.clone(), fit(of, found, &place)?)),
                    None if required.is_some_and(|all| all.iter().any(|one| one.as_str() == Some(name))) => {
                        return Err(format!("{place}: is required"));
                    }
                    None => {}
                }
            }
            Ok(Value::Object(kept))
        }
        other => Ok(other),
    }
}

/// Whether the node reads this kind of JSON value.
fn takes(schema: &Value, value: &Value) -> bool {
    // `int | str | None` is written as one `anyOf` inside another.
    if let Some(members) = schema.get("anyOf").and_then(Value::as_array) {
        return members.iter().any(|member| takes(member, value));
    }
    if let Some(choices) = schema.get("enum").and_then(Value::as_array) {
        return choices.first().is_some_and(|one| std::mem::discriminant(one) == std::mem::discriminant(value));
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("null") => value.is_null(),
        Some("boolean") => value.is_boolean(),
        Some("integer") => value.is_i64(),
        Some("number") => value.is_number(),
        Some("string") => value.is_string(),
        Some("array") => value.is_array(),
        Some("object") => value.is_object(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::known;

    #[test]
    fn a_time_span_with_a_limit_is_taken_and_an_unknown_rule_is_not() {
        // What the engine writes for a `timedelta` with a least value. It checks the limit itself.
        let span = json!({"type": "string", "format": "iso8601-duration", "pattern": "P", "description": "Least 1s."});
        assert!(known(&json!({"type": "object", "properties": {"wait": span}})).is_ok());
        assert!(known(&json!({"type": "array", "uniqueItems": true})).is_err());
    }
}
