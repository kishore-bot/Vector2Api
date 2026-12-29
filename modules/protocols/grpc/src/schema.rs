//! The JSON Schema that `engine.routes/1` gives, as the few shapes that protobuf
//! has. What protobuf cannot say goes as one field with JSON text.

use serde_json::Value as Json;

use crate::model::is_name;

/// The deepest schema that becomes messages. Deeper is JSON text.
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shape {
    Bool,
    Int,
    Double,
    Text,
    /// Anything else: JSON in `bytes`.
    Json,
    List(Box<Shape>),
    Object(Vec<Prop>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prop {
    pub name: String,
    pub shape: Shape,
    pub required: bool,
    /// `null` is a value too. A field that is left out says it.
    pub nullable: bool,
}

/// The shape of a schema, and whether `null` is one of its values.
pub(crate) fn shape(schema: &Json) -> (Shape, bool) {
    read(schema, 0)
}

fn read(schema: &Json, depth: usize) -> (Shape, bool) {
    if depth > MAX_DEPTH {
        return (Shape::Json, false);
    }
    if let Some(Json::Array(options)) = schema.get("anyOf") {
        let is_null = |one: &Json| one.get("type").and_then(Json::as_str) == Some("null");
        if let [first, second] = options.as_slice()
            && is_null(second)
            && !is_null(first)
        {
            return (read(first, depth + 1).0, true);
        }
        return (Shape::Json, false);
    }
    if let Some(Json::Array(values)) = schema.get("enum") {
        let shape = if values.iter().all(Json::is_string) {
            Shape::Text
        } else if values.iter().all(Json::is_i64) {
            Shape::Int
        } else {
            Shape::Json
        };
        return (shape, false);
    }
    let shape = match schema.get("type").and_then(Json::as_str) {
        Some("boolean") => Shape::Bool,
        Some("integer") => Shape::Int,
        Some("number") => Shape::Double,
        Some("string") => Shape::Text,
        Some("array") => match schema.get("items").map(|items| read(items, depth + 1)) {
            // A list of values that may be null cannot be `repeated`.
            Some((item, false)) => Shape::List(Box::new(item)),
            _ => Shape::Json,
        },
        Some("object") => object(schema, depth),
        _ => Shape::Json,
    };
    (shape, false)
}

fn object(schema: &Json, depth: usize) -> Shape {
    let Some(Json::Object(properties)) = schema.get("properties") else {
        return Shape::Json;
    };
    // A name that is no protobuf name keeps the whole object as JSON.
    if !properties.keys().all(|name| is_name(name)) {
        return Shape::Json;
    }
    let required = schema.get("required").and_then(Json::as_array);
    let props = properties.iter().map(|(name, value)| {
        let (shape, nullable) = read(value, depth + 1);
        let required = required.is_some_and(|names| names.iter().any(|one| one.as_str() == Some(name)));
        Prop { name: name.clone(), shape, required, nullable }
    });
    Shape::Object(props.collect())
}
