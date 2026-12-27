//! What `success=`, the wrapper and `errors=` of a route change in its
//! `responses`.

use serde_json::{Map, Value, json};

use crate::route::Route;

/// Rebuilds the responses that `document` made for a plain route. `answer` is
/// the schema of the data, when it can be described.
pub(crate) fn apply(
    responses: &mut Map<String, Value>,
    route: &Route,
    media: &str,
    answer: Option<Value>,
    schemas: &mut Map<String, Value>,
) {
    let Some(told) = &route.told else { return };
    let wrapper = told.get("wrapper").filter(|one| one.is_object());
    let status = told["status"].as_u64().unwrap_or(200);
    if let Some(mut success) = responses.remove("200") {
        if let Some(wrapper) = wrapper {
            let data = answer.unwrap_or_else(|| json!({}));
            let title = route.answer.as_ref().and_then(|schema| schema["title"].as_str()).unwrap_or(&route.id);
            let name = format!("{}.{title}", wrapper["name"].as_str().unwrap_or("Wrapped"));
            schemas.entry(name.clone()).or_insert_with(|| wrapped(wrapper, data));
            success["content"] = json!({"application/json": {"schema": reference(&name)}});
        }
        if status == 204 {
            success.as_object_mut().map(|one| one.remove("content"));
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
        responses.insert(status.to_string(), success);
    }
    let refusal = wrapper.map(|wrapper| {
        let name = format!("{}.Error", wrapper["name"].as_str().unwrap_or("Wrapped"));
        schemas.entry(name.clone()).or_insert_with(|| {
            let error = json!({"type": "object", "required": ["code"], "properties": {
                "code": {"type": "string"}, "fields": {"type": "array", "items": {"type": "object"}}}});
            wrapped(wrapper, error)
        });
        json!({"application/json": {"schema": reference(&name)}})
    });
    let plain = json!({media: {"schema": {"$ref": "#/components/schemas/Error"}}});
    for error in told["errors"].as_array().into_iter().flatten() {
        let status = error["status"].as_u64().unwrap_or(500).to_string();
        let code = error["code"].as_str().unwrap_or_default();
        let text = error["text"].as_str().unwrap_or_default();
        let line = format!("{code}: {text}");
        let kept = responses.get(&status).and_then(|one| one["description"].as_str());
        // Two declared classes may share a status; the engine's own line gives way.
        let text = match kept {
            Some(kept) if kept.starts_with("E_") => format!("{kept}\n\n{line}"),
            _ => line,
        };
        responses.insert(status, json!({"description": text, "content": plain.clone()}));
    }
    // An error of a wrapped route has the form of the wrapper.
    if let Some(content) = refusal {
        for (status, response) in responses.iter_mut() {
            if status.starts_with('4') || status.starts_with('5') {
                let about = response["description"].as_str().unwrap_or("The request was refused.").to_owned();
                *response = json!({"description": about, "content": content.clone()});
            }
        }
    }
}

fn reference(name: &str) -> Value {
    json!({"$ref": format!("#/components/schemas/{name}")})
}

/// The wrapper around `data`: on an error `data` stands under `error`.
fn wrapped(wrapper: &Value, data: Value) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for field in wrapper["order"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let (name, schema) = if wrapper["success"] == field {
            (field, json!({"type": "boolean"}))
        } else if wrapper["message"] == field {
            (field, json!({"type": "string"}))
        } else if data["properties"]["code"].is_object() {
            ("error", data.clone())
        } else {
            (field, data.clone())
        };
        required.push(Value::from(name));
        properties.insert(name.to_owned(), schema);
    }
    json!({"type": "object", "required": required, "properties": properties})
}
