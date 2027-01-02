//! The schema of a typed answer as anthropic takes it. Its API refuses a request whose
//! schema has limits of numbers and lists (platform.claude.com/docs/en/build-with-claude/
//! structured-outputs/schema-rules, read 1 January 2027). So they go into `description`,
//! where the model reads them. The answer is still checked against the whole type.

use serde_json::{Map, Value, json};

/// Words that the API refuses, and how the model is told.
const LIMITS: [(&str, &str); 9] = [
    ("minimum", "At least"),
    ("maximum", "At most"),
    ("exclusiveMinimum", "More than"),
    ("exclusiveMaximum", "Less than"),
    ("multipleOf", "A multiple of"),
    ("minItems", "Fewest items:"),
    ("maxItems", "Most items:"),
    ("minProperties", "Fewest entries:"),
    ("maxProperties", "Most entries:"),
];
const FORMATS: [&str; 10] =
    ["date-time", "time", "date", "duration", "email", "hostname", "uri", "ipv4", "ipv6", "uuid"];

pub(crate) fn fitted(schema: Value) -> Value {
    let Value::Object(mut map) = schema else { return schema };
    let mut said: Vec<String> = map.get("description").and_then(Value::as_str).map(str::to_owned).into_iter().collect();
    map.remove("$schema");
    // One item or none is the only limit of a list that the API takes.
    let few = map.get("minItems").and_then(Value::as_u64).is_some_and(|least| least <= 1);
    for (word, text) in LIMITS {
        if word == "minItems" && few {
            continue;
        }
        if let Some(limit) = map.remove(word) {
            said.push(format!("{text} {limit}."));
        }
    }
    if map.remove("uniqueItems") == Some(Value::Bool(true)) {
        said.push("No item twice.".into());
    }
    for word in ["format", "contentEncoding"] {
        let known = |form: &str| word == "format" && FORMATS.contains(&form);
        if let Some(form) = map.get(word).and_then(Value::as_str).filter(|form| !known(form)).map(str::to_owned) {
            map.remove(word);
            said.push(format!("Written as {form}."));
        }
    }
    // Looking ahead or back and the edge of a word are not taken.
    let hard = |pattern: &str| pattern.contains("(?=") || pattern.contains("(?!") || pattern.contains("(?<") || pattern.contains("\\b") || pattern.contains("\\B");
    if let Some(pattern) = map.get("pattern").and_then(Value::as_str).filter(|one| hard(one)).map(str::to_owned) {
        map.remove("pattern");
        said.push(format!("It matches {pattern}."));
    }
    places(&mut map, &mut said);
    for word in ["items", "anyOf", "allOf", "oneOf"] {
        if let Some(inner) = map.remove(word) {
            // `oneOf` is refused. Our types never overlap in a way that matters to the model.
            let name = if word == "oneOf" { "anyOf" } else { word };
            map.insert(name.into(), each(inner));
        }
    }
    for word in ["properties", "$defs", "definitions"] {
        if let Some(Value::Object(named)) = map.remove(word) {
            let named: Map<String, Value> = named.into_iter().map(|(name, one)| (name, fitted(one))).collect();
            map.insert(word.into(), named.into());
        }
    }
    if !said.is_empty() {
        map.insert("description".into(), said.join(" ").into());
    }
    Value::Object(map)
}

fn each(inner: Value) -> Value {
    match inner {
        Value::Array(all) => all.into_iter().map(fitted).collect(),
        one => fitted(one),
    }
}

/// A list with a type for each place becomes a list of any of them.
fn places(map: &mut Map<String, Value>, said: &mut Vec<String>) {
    if let Some(Value::Array(types)) = map.remove("prefixItems") {
        let order: Vec<String> = types.iter().map(Value::to_string).collect();
        said.push(format!("Exactly one item for each of these, in this order: {}.", order.join(", ")));
        map.insert("items".into(), json!({"anyOf": types}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key of the schema itself; the names of properties are no keys of it.
    fn keys(schema: &Value, found: &mut Vec<String>) {
        match schema {
            Value::Object(map) => {
                for (key, value) in map {
                    found.push(key.clone());
                    match (key.as_str(), value) {
                        ("properties", Value::Object(named)) => named.values().for_each(|one| keys(one, found)),
                        _ => keys(value, found),
                    }
                }
            }
            Value::Array(all) => all.iter().for_each(|one| keys(one, found)),
            _ => {}
        }
    }

    #[test]
    fn no_refused_word_is_left_and_the_model_is_told() {
        let given = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object", "required": ["maximum"], "additionalProperties": false,
            "properties": {
                "maximum": {"type": "integer", "minimum": 1, "maximum": 9, "description": "A mark."},
                "tags": {"type": "array", "minItems": 2, "maxItems": 5, "uniqueItems": true,
                         "items": {"type": "string", "minLength": 1, "maxLength": 20}},
                "one": {"type": "array", "minItems": 1, "maxItems": 3, "items": {"type": "number", "multipleOf": 0.5}},
                "at": {"anyOf": [{"type": "string", "format": "time-local", "pattern": "^[0-9]+$"}, {"type": "null"}]},
                "raw": {"type": "string", "contentEncoding": "base64url", "maxLength": 8},
                "pair": {"type": "array", "prefixItems": [{"type": "integer", "minimum": 0}, {"type": "string"}],
                         "items": false, "minItems": 2, "maxItems": 2},
                "day": {"type": "string", "format": "date"},
                "odd": {"type": "string", "pattern": "^(?!x)y"}
            }
        });
        let made = fitted(given);
        let mut found = Vec::new();
        keys(&made, &mut found);
        for word in ["$schema", "minimum", "maximum", "maxItems", "multipleOf", "uniqueItems", "prefixItems", "contentEncoding"] {
            assert!(!found.iter().any(|key| key == word), "{word} in {made}");
        }
        let of = |name: &str| made["properties"][name].clone();
        assert_eq!(of("maximum"), json!({"type": "integer", "description": "A mark. At least 1. At most 9."}));
        assert_eq!(of("tags")["description"], "Fewest items: 2. Most items: 5. No item twice.");
        assert_eq!(of("tags")["items"], json!({"type": "string", "minLength": 1, "maxLength": 20}));
        assert_eq!(of("one")["minItems"], 1);
        assert_eq!(of("at")["anyOf"][0]["description"], "Written as time-local.");
        assert_eq!(of("pair")["items"]["anyOf"][0], json!({"type": "integer", "description": "At least 0."}));
        assert_eq!(of("day"), json!({"type": "string", "format": "date"}));
        assert!(of("odd").get("pattern").is_none());
        assert_eq!(made["required"], json!(["maximum"]));
    }

    #[test]
    fn a_plain_schema_stays_as_it_is() {
        let plain = json!({"type": "object", "properties": {"a": {"enum": ["x", 1, null]}}, "required": [], "additionalProperties": false});
        assert_eq!(fitted(plain.clone()), plain);
    }
}
