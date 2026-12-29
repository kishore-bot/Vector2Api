//! The OpenAPI 3.2 document. Names are stable: they come from the handler names.

use serde_json::{Map, Value, json};

use crate::answers;
use crate::groups;
use crate::route::Route;
use crate::security::Auth;
use crate::settings::Config;

/// The newest patch of OpenAPI when this was written.
pub(crate) const VERSION: &str = "3.2.1";

/// The statuses that the engine answers with, and their names in `components`.
const ERRORS: [(u16, &str, &str); 12] = [
    (400, "BadRequest", "The request cannot be read: a broken head, body or JSON."),
    (401, "Unauthorized", "Send one valid bearer token."),
    (403, "Forbidden", "The caller may not do this."),
    (404, "NotFound", "There is no such thing. `fields` names a value that points to nothing."),
    (409, "Conflict", "The request clashes with the current state. `fields` names the values, when they are known."),
    (413, "TooLarge", "The body is too large."),
    (415, "MediaType", "Send the body as content-type application/json."),
    (422, "Invalid", "A value breaks a rule. `fields` has every problem."),
    (429, "TooMany", "Too many requests."),
    (500, "Internal", "Internal error."),
    (503, "Busy", "The server is busy, try again."),
    (504, "Deadline", "The answer took too long."),
];

/// The methods that OpenAPI 3.2 has a field for. Others go under `additionalOperations`.
const METHODS: [&str; 9] = ["get", "put", "post", "delete", "options", "head", "patch", "trace", "query"];

fn applies(status: u16, route: &Route) -> bool {
    match status {
        400 | 422 => takes_input(route),
        401 | 403 => !route.public,
        404 => !route.in_path.is_empty(),
        409 => route.method != "GET" && route.method != "QUERY",
        413 | 415 => route.body.is_some(),
        _ => true,
    }
}

fn takes_input(route: &Route) -> bool {
    !route.in_path.is_empty() || !route.sent.is_empty() || route.body.is_some()
}

fn content(media: &str, schema: Option<Value>, example: Option<&Value>) -> Value {
    let mut item = Map::new();
    if let Some(schema) = schema {
        item.insert("schema".into(), schema);
    }
    if let Some(example) = example {
        item.insert("example".into(), example.clone());
    }
    json!({ media: item })
}

fn operation(route: &Route, auth: &Auth, media: &str, schemas: &mut Map<String, Value>) -> Value {
    let mut named = |suffix: &str, schema: &Value| {
        let name = format!("{}.{suffix}", route.id);
        schemas.insert(name.clone(), schema.clone());
        json!({"$ref": format!("#/components/schemas/{name}")})
    };
    let mut parameters: Vec<Value> = route
        .in_path
        .iter()
        .map(|(name, schema)| json!({"name": name, "in": "path", "required": true, "schema": schema}))
        .collect();
    parameters.extend(route.sent.iter().map(|one| {
        json!({"name": one.name, "in": one.place, "required": one.required, "schema": one.schema})
    }));
    if route.once {
        parameters.push(json!({"name": "Idempotency-Key", "in": "header", "required": false,
            "description": "The same key with the same request gets the first answer again, and nothing runs.",
            "schema": {"type": "string", "minLength": 1}}));
    }
    let success = if route.stream {
        json!({"description": "A stream of events.", "content": content("text/event-stream", None, None)})
    } else {
        let schema = route.answer.as_ref().map(|schema| named("Answer", schema));
        json!({"description": "Done.", "content": content("application/json", schema, route.doc.response.as_ref())})
    };
    let mut responses = Map::from_iter([("200".to_owned(), success)]);
    for (status, name, _) in ERRORS {
        if applies(status, route) {
            responses.insert(status.to_string(), json!({"$ref": format!("#/components/responses/{name}")}));
        }
    }
    if route.once {
        let reused = "The Idempotency-Key was used for another request (`E_IDEMPOTENCY_KEY`).";
        let description = match takes_input(route) {
            true => format!("A value breaks a rule (`E_VALIDATION`), or: {reused}"),
            false => reused.to_owned(),
        };
        responses.insert("422".to_owned(), json!({"description": description,
            "content": content(media, Some(json!({"$ref": "#/components/schemas/Error"})), None)}));
        // Also for a key that is not 1 to 255 visible characters.
        responses.insert("400".to_owned(), json!({"$ref": "#/components/responses/BadRequest"}));
    }
    let security = match route.public {
        true => json!([]),
        false => auth.needs(route.allow.as_deref()),
    };
    let mut made = json!({
        "operationId": route.id,
        "tags": [route.tag],
        "security": security,
        "responses": responses,
    });
    if !route.doc.summary.is_empty() {
        made["summary"] = route.doc.summary.clone().into();
    }
    if !route.doc.description.is_empty() {
        made["description"] = route.doc.description.clone().into();
    }
    if let Some(permission) = &route.allow {
        made["x-permission"] = permission.clone().into();
    }
    if let Some(seconds) = route.fresh {
        made["x-fresh"] = seconds.into();
    }
    if !parameters.is_empty() {
        made["parameters"] = parameters.into();
    }
    if let Some(body) = &route.body {
        let schema = named("Body", body);
        made["requestBody"] = json!({
            "required": true,
            "content": content("application/json", Some(schema), route.doc.request.as_ref()),
        });
    }
    if let Some(form) = route.told.as_ref().and_then(|told| told.get("form")) {
        let schema = form["schema"].clone();
        let mut types = serde_json::Map::new();
        // A file can only be sent in parts.
        if form["files"] != true {
            types.insert("application/x-www-form-urlencoded".to_owned(), json!({"schema": schema}));
        }
        types.insert("multipart/form-data".to_owned(), json!({"schema": schema}));
        made["requestBody"] = json!({"required": true, "content": types});
    }
    if let Some(responses) = made["responses"].as_object_mut() {
        answers::apply(responses, route, media, schemas, about, fields_schema());
    }
    made
}

/// What the engine says about a status of its own.
fn about(status: &str) -> &'static str {
    let found = ERRORS.iter().find(|one| status.parse() == Ok(one.0));
    found.map_or("The request was refused.", |one| one.2)
}

/// The list of problems of an input that breaks a rule.
fn fields_schema() -> Value {
    json!({"type": "array", "items": {"type": "object", "properties": {
        "in": {"type": "string"}, "field": {"type": "string"}, "rule": {"type": "string"},
        "limit": {"type": "number"}, "message": {"type": "string"}}}})
}

/// The shape of every error of the engine.
fn error_schema(problem: bool) -> Value {
    let fields = fields_schema();
    if problem {
        return json!({"type": "object", "required": ["type", "title", "status", "detail", "code"], "properties": {
            "type": {"type": "string"}, "title": {"type": "string"}, "status": {"type": "integer"},
            "detail": {"type": "string"}, "code": {"type": "string"}, "fields": fields}});
    }
    json!({"type": "object", "required": ["error"], "properties": {"error": {"type": "object",
        "required": ["code", "message"],
        "properties": {"code": {"type": "string"}, "message": {"type": "string"}, "fields": fields}}}})
}

pub(crate) fn make(config: &Config, routes: &[Route], auth: &Auth) -> Value {
    let mut schemas = Map::new();
    let mut paths = Map::new();
    let media = if config.problem { "application/problem+json" } else { "application/json" };
    for route in routes {
        let made = operation(route, auth, media, &mut schemas);
        let item = paths.entry(route.path.clone()).or_insert_with(|| json!({}));
        let method = route.method.to_ascii_lowercase();
        if METHODS.contains(&method.as_str()) {
            item[method] = made;
        } else {
            item["additionalOperations"][route.method.as_str()] = made;
        }
    }
    schemas.insert("Error".into(), error_schema(config.problem));
    let responses: Map<String, Value> = ERRORS
        .iter()
        .map(|(_, name, about)| {
            let schema = json!({"$ref": "#/components/schemas/Error"});
            let made = json!({"description": about, "content": content(media, Some(schema), None)});
            ((*name).to_owned(), made)
        })
        .collect();
    let webhooks = groups::webhooks(routes, &mut schemas);
    let mut info = json!({"title": config.title, "version": config.version});
    if !config.description.is_empty() {
        info["description"] = config.description.clone().into();
    }
    let mut document = json!({
        "openapi": VERSION,
        "info": info,
        "tags": groups::tags(routes),
        "paths": paths,
        "components": {
            "schemas": schemas,
            "responses": responses,
            "securitySchemes": auth.schemes(),
        },
    });
    if !webhooks.is_empty() {
        document["webhooks"] = webhooks.into();
    }
    if auth.login.as_object().is_some_and(|ways| !ways.is_empty()) {
        document["x-login"] = auth.login.clone();
    }
    if !config.server.is_empty() {
        document["servers"] = json!([{"url": config.server}]);
    }
    document
}
