//! The one JSON object that `engine.call/1` takes, by the names of the
//! handler's parameters.

use serde_json::{Map, Value as Json};
use v2_sdk::Error;

fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn json(text: &[u8], what: &str) -> Result<Json, Error> {
    serde_json::from_slice(text).map_err(|error| invalid(format!("{what} is not JSON: {error}")))
}

fn written(object: Map<String, Json>) -> Vec<u8> {
    Json::Object(object).to_string().into_bytes()
}

/// The properties and the required names of an input schema.
struct Schema(Json);

impl Schema {
    fn read(text: &str) -> Result<Self, Error> {
        json(text.as_bytes(), "the schema of the route").map(Self)
    }

    fn has(&self, name: &str) -> bool {
        self.0["properties"].get(name).is_some()
    }

    fn required(&self) -> impl Iterator<Item = &str> {
        self.0["required"].as_array().into_iter().flatten().filter_map(Json::as_str)
    }

    /// An object, a list or one of several: not what a path or a query holds.
    fn structured(&self, name: &str) -> bool {
        let property = &self.0["properties"][name];
        matches!(property["type"].as_str(), Some("object" | "array")) || property.get("anyOf").is_some()
    }
}

/// The input of a call by handler. `names` are the parameters of the method in
/// their order; those that a client does not send, such as the caller, are
/// passed over.
///
/// # Errors
/// There are more values than the route takes, or one is given twice.
pub fn of_handler(schema: &str, names: &[String], positional: &[u8], keywords: &[u8]) -> Result<Vec<u8>, Error> {
    let schema = Schema::read(schema)?;
    let (Json::Array(positional), Json::Object(keywords)) =
        (json(positional, "the arguments")?, json(keywords, "the keywords")?)
    else {
        return Err(invalid("the arguments are a list and the keywords an object"));
    };
    let mut free = names.iter().filter(|name| schema.has(name));
    let mut object = Map::new();
    for value in positional {
        let name = free.next().ok_or_else(|| invalid("more values than the route takes"))?;
        object.insert(name.clone(), value);
    }
    for (name, value) in keywords {
        if object.insert(name.clone(), value).is_some() {
            return Err(invalid(format!("{name} is given twice")));
        }
    }
    Ok(written(object))
}

/// `%41` and `+` of a query.
fn decoded(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        rest = tail;
        let hex = |pair: &[u8]| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok();
        match first {
            b'+' => out.push(b' '),
            b'%' if let Some(byte) = tail.get(..2).and_then(hex) => {
                out.push(byte);
                rest = &tail[2..];
            }
            other => out.push(other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A text of a path or a query, as the value that the parameter takes.
fn value_of(schema: &Schema, name: &str, text: String) -> Json {
    let kind = schema.0["properties"][name]["type"].as_str();
    let parsed = matches!(kind, Some("integer" | "number" | "boolean"))
        .then(|| serde_json::from_str::<Json>(&text).ok())
        .flatten()
        .filter(|value| value.is_number() || value.is_boolean());
    parsed.unwrap_or(Json::String(text))
}

/// The input of a call by path: the path values, the query, and the body under
/// the name of the one parameter that can be the body.
///
/// # Errors
/// The query names a value twice, or it is not certain which parameter is the
/// body.
pub fn of_path(schema: &str, path: Vec<(String, String)>, query: &str, body: Option<&[u8]>) -> Result<Vec<u8>, Error> {
    let schema = Schema::read(schema)?;
    let mut object = Map::new();
    for (name, text) in path {
        let value = value_of(&schema, &name, text);
        object.insert(name, value);
    }
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, text) = pair.split_once('=').unwrap_or((pair, ""));
        let (name, text) = (decoded(name), decoded(text));
        let value = value_of(&schema, &name, text);
        if object.insert(name.clone(), value).is_some() {
            return Err(invalid(format!("{name} is given twice")));
        }
    }
    if let Some(body) = body {
        let body = json(body, "the body")?;
        let mut open = schema.required().filter(|name| !object.contains_key(*name) && schema.structured(name));
        let (Some(name), None) = (open.next(), open.next()) else {
            return Err(invalid(
                "which parameter the body belongs to is not certain for this route. Use client.call",
            ));
        };
        let name = name.to_owned();
        object.insert(name, body);
    }
    Ok(written(object))
}

#[cfg(test)]
mod tests {
    use super::{of_handler, of_path};

    const SCHEMA: &str = r#"{"properties":{"id":{"type":"integer"},"note":{"type":"string"},"order":{"type":"object"}},"required":["id","order"]}"#;

    #[test]
    fn the_caller_is_passed_over_and_places_follow_the_method() {
        let names = ["caller", "id", "order"].map(String::from);
        let input = of_handler(SCHEMA, &names, br#"[7,{"a":1}]"#, br#"{"note":"x"}"#).expect("valid");
        assert_eq!(input, br#"{"id":7,"note":"x","order":{"a":1}}"#);
        assert!(of_handler(SCHEMA, &names, b"[7,{},1]", b"{}").is_err());
        assert!(of_handler(SCHEMA, &names, b"[7]", br#"{"id":8}"#).is_err());
    }

    #[test]
    fn a_path_call_puts_each_part_under_its_name() {
        let path = vec![("id".to_owned(), "7".to_owned())];
        let input = of_path(SCHEMA, path, "note=a+b%21", Some(b"{}")).expect("valid");
        assert_eq!(input, br#"{"id":7,"note":"a b!","order":{}}"#);
        assert!(of_path(SCHEMA, Vec::new(), "note=1&note=2", None).is_err());
        assert!(of_path(r#"{"properties":{}}"#, Vec::new(), "", Some(b"{}")).is_err());
    }
}
