//! What `success=`, the wrapper and `errors=` of a route change in its
//! `responses`.

use serde_json::{Map, Value, json};

use crate::route::Route;

/// Rebuilds the responses that `document` made for a plain route.
pub(crate) fn apply(
    responses: &mut Map<String, Value>,
    route: &Route,
    media: &str,
    schemas: &mut Map<String, Value>,
    // The line of a response that only points into `components`.
    about: impl Fn(&str) -> &'static str,
    // The `fields` of an error of the engine.
    fields: Value,
) {
    let Some(told) = &route.told else { return };
    let wrapper = told.get("wrapper").filter(|one| one.is_object());
    let status = told["status"].as_u64().unwrap_or(200);
    if let Some(mut success) = responses.remove("200") {
        // A stream is never wrapped.
        if let Some(wrapper) = wrapper.filter(|_| !route.stream) {
            let data = route.answer.clone().unwrap_or_else(|| json!({}));
            let title = data["title"].as_str().unwrap_or(&route.id);
            let name = format!("{}.{title}", wrapper["name"].as_str().unwrap_or("Wrapped"));
            let schema = wrapped(wrapper, data, false);
            success["content"] = json!({"application/json": {"schema": component(schemas, name, &route.id, schema)}});
        }
        if status == 204 {
            success.as_object_mut().map(|one| one.remove("content"));
        }
        // Answers that are not JSON, by their media types.
        let json_too = route.answer.as_ref().is_some_and(|answer| answer["type"] != "null");
        let others: Vec<&str> = told["content"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !others.is_empty() {
            let mut content = match success["content"].as_object() {
                Some(content) if json_too => content.clone(),
                _ => Map::new(),
            };
            for media in &others {
                let format = if media.starts_with("text/") { "text" } else { "binary" };
                content.insert((*media).to_owned(), json!({"schema": {"type": "string", "format": format}}));
            }
            success["content"] = content.into();
        }
        let mut headers = Map::new();
        for header in told["headers"].as_array().into_iter().flatten() {
            if let Some(name) = header[0].as_str() {
                headers.insert(name.to_owned(), json!({"schema": {"type": "string", "const": header[1]}}));
            }
        }
        if told["location"] == true {
            headers.insert("Location".into(), json!({"schema": {"type": "string"}}));
        }
        if !headers.is_empty() {
            success["headers"] = headers.into();
        }
        // A route that only redirects has no answer of its own.
        if told["redirect"] != true || json_too || !others.is_empty() {
            responses.insert(status.to_string(), success);
        }
    }
    if told["redirect"] == true {
        responses.insert("303".to_owned(), json!({
            "description": "Sent on to another address. 307 or 308 when the method says so.",
            "headers": {"Location": {"schema": {"type": "string"}}},
        }));
    }
    let plain = json!({media: {"schema": {"$ref": "#/components/schemas/Error"}}});
    for error in told["errors"].as_array().into_iter().flatten() {
        let status = error["status"].as_u64().unwrap_or(500).to_string();
        let code = error["code"].as_str().unwrap_or_default();
        let text = error["text"].as_str().unwrap_or_default();
        let line = format!("{code}: {text}");
        // The engine's own line and that of another class with this status stay.
        let text = match responses.get(&status) {
            Some(kept) => format!("{}\n\n{line}", kept["description"].as_str().unwrap_or_else(|| about(&status))),
            None => line,
        };
        responses.insert(status, json!({"description": text, "content": plain.clone()}));
    }
    // An error of a wrapped route has the form of the wrapper.
    let Some(wrapper) = wrapper else { return };
    let error = json!({"type": "object", "required": ["code"],
        "properties": {"code": {"type": "string"}, "fields": fields}});
    let name = format!("{}.Error", wrapper["name"].as_str().unwrap_or("Wrapped"));
    let refusal = component(schemas, name, &route.id, wrapped(wrapper, error, true));
    for (status, response) in responses.iter_mut() {
        if status.starts_with('4') || status.starts_with('5') {
            let text = response["description"].as_str().unwrap_or_else(|| about(status)).to_owned();
            *response = json!({"description": text, "content": {"application/json": {"schema": refusal.clone()}}});
        }
    }
}

/// Puts `schema` under `name`, one for all routes that have the same. Another
/// shape under that name gets the name of its route.
fn component(schemas: &mut Map<String, Value>, name: String, route: &str, schema: Value) -> Value {
    let name = match schemas.get(&name) {
        Some(kept) if *kept != schema => format!("{route}.{name}"),
        _ => name,
    };
    let reference = json!({"$ref": format!("#/components/schemas/{name}")});
    schemas.insert(name, schema);
    reference
}

/// The wrapper around `data`; with `refused` it is the form of an error.
fn wrapped(wrapper: &Value, data: Value, refused: bool) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for field in wrapper["order"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let (name, schema) = if wrapper["success"] == field {
            (field, json!({"type": "boolean"}))
        } else if wrapper["message"] == field {
            (field, json!({"type": "string"}))
        } else if refused {
            ("error", data.clone())
        } else {
            (field, data.clone())
        };
        required.push(Value::from(name));
        properties.insert(name.to_owned(), schema);
    }
    json!({"type": "object", "required": required, "properties": properties})
}
