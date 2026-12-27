//! A Postman collection, format 2.1. The token stays an empty variable.

use serde_json::{Value, json};

use crate::collection::{about, body, colon_path, headers, query, server, tags};
use crate::route::Route;
use crate::settings::Config;

const SCHEMA: &str = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";

fn request(route: &Route) -> Value {
    let path = colon_path(&route.path);
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let query: Vec<Value> = query(route)
        .map(|one| json!({"key": one.name, "value": "", "disabled": !one.required}))
        .collect();
    let variables: Vec<Value> = route.in_path.iter().map(|(name, _)| json!({"key": name, "value": ""})).collect();
    let mut made = json!({
        "method": route.method,
        "header": headers(route)
            .into_iter()
            .map(|(name, value, needed)| json!({"key": name, "value": value, "disabled": !needed}))
            .collect::<Vec<_>>(),
        "url": {
            "raw": format!("{{{{baseUrl}}}}{path}"),
            "host": ["{{baseUrl}}"],
            "path": parts,
            "query": query,
            "variable": variables,
        },
        "description": about(route),
    });
    if route.public {
        made["auth"] = json!({"type": "noauth"});
    }
    if let Some(body) = body(route) {
        if let Some(lines) = made["header"].as_array_mut() {
            lines.push(json!({"key": "Content-Type", "value": "application/json"}));
        }
        made["body"] = json!({"mode": "raw", "raw": body, "options": {"raw": {"language": "json"}}});
    }
    made
}

pub(crate) fn make(config: &Config, routes: &[Route]) -> Value {
    let folders: Vec<Value> = tags(routes)
        .into_iter()
        .map(|(tag, members)| {
            let items: Vec<Value> =
                members.iter().map(|route| json!({"name": route.id, "request": request(route)})).collect();
            json!({"name": tag, "item": items})
        })
        .collect();
    json!({
        "info": {"name": config.title, "schema": SCHEMA},
        "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "{{token}}", "type": "string"}]},
        "variable": [{"key": "baseUrl", "value": server(config)}, {"key": "token", "value": ""}],
        "item": folders,
    })
}
