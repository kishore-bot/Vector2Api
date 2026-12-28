//! One route as `engine.routes/1` gives it, and where each parameter goes.

use serde_json::Value;
use v2_sdk::Val;

use crate::docstring::{self, Doc};
use crate::schema;

pub(crate) struct Route {
    /// `Unit.method`, made unique: two classes may share a name.
    pub(crate) id: String,
    /// Its place among the operations: the order in which the app declares them.
    pub(crate) number: i64,
    /// `tag=` of the unit, or the name of its class.
    pub(crate) tag: String,
    /// The line about the tag.
    pub(crate) about: String,
    /// `fresh=`: the most seconds since the login.
    pub(crate) fresh: Option<u64>,
    /// The events that it sends to other servers.
    pub(crate) webhooks: Vec<Event>,
    /// Upper case.
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) stream: bool,
    pub(crate) public: bool,
    /// It takes an `Idempotency-Key`.
    pub(crate) once: bool,
    pub(crate) allow: Option<String>,
    pub(crate) doc: Doc,
    /// The path parameters in the order of the path, each with its schema.
    pub(crate) in_path: Vec<(String, Value)>,
    /// The values of the query, of headers and of cookies.
    pub(crate) sent: Vec<Sent>,
    pub(crate) body: Option<Value>,
    pub(crate) answer: Option<Value>,
    /// `success=`, the wrapper and `errors=`; None for a route without them.
    pub(crate) told: Option<Value>,
}

/// One `@outgoing` class of `@sends`.
pub(crate) struct Event {
    pub(crate) name: String,
    pub(crate) about: String,
    pub(crate) schema: Value,
}

/// One value outside the path and the body.
pub(crate) struct Sent {
    /// `query`, `header` or `cookie`.
    pub(crate) place: String,
    /// As the client writes it.
    pub(crate) name: String,
    pub(crate) schema: Value,
    pub(crate) required: bool,
}

/// The names in `{}` of a path.
fn placeholders(path: &str) -> Vec<&str> {
    path.split('/').filter_map(|part| part.strip_prefix('{')?.strip_suffix('}')).collect()
}

/// Without a place of its own, an object or a list that is not in the path is
/// the body.
fn is_body(schema: &Value) -> bool {
    matches!(schema["type"].as_str(), Some("object" | "array"))
}

fn text(value: &Val) -> Option<&str> {
    match value {
        Val::Text(text) => Some(text),
        _ => None,
    }
}

fn flag(value: &Val) -> Option<bool> {
    match value {
        Val::Bool(flag) => Some(*flag),
        _ => None,
    }
}

/// `[number, name, method, path, read, stream, public, allow, about, input, output]`,
/// then `once`, `answers`, `places` and `page`, which the module asks for.
fn route(row: &Val) -> Option<Route> {
    let Val::List(fields) = row else { return None };
    let [number, name, method, path, _, stream, public, allow, about, input, output, more @ ..] = fields.as_slice() else {
        return None;
    };
    let (name, path) = (text(name)?, text(path)?);
    let input: Value = serde_json::from_str(text(input)?).ok()?;
    let answer = match text(output) {
        Some(output) => Some(schema::clean(serde_json::from_str(output).ok()?)),
        None => None,
    };
    let required: Vec<&str> = input["required"].as_array()?.iter().filter_map(Value::as_str).collect();
    let properties = input["properties"].as_object()?;
    let names = placeholders(path);
    let in_path = names
        .iter()
        .map(|name| {
            let found = properties.get(*name).cloned().unwrap_or_else(|| serde_json::json!({"type": "string"}));
            ((*name).to_owned(), schema::clean(found))
        })
        .collect();
    let (mut sent, mut body) = (Vec::new(), None);
    let places: Value = more.get(2).and_then(text).and_then(|places| serde_json::from_str(places).ok()).unwrap_or_default();
    for (parameter, found) in properties {
        if names.contains(&parameter.as_str()) {
            continue;
        }
        let at = places.get(parameter);
        if at.is_none() && is_body(found) {
            body = Some(schema::clean(found.clone()));
            continue;
        }
        let said = |key: &str| at.and_then(|at| at[key].as_str()).map(str::to_owned);
        sent.push(Sent {
            place: said("in").unwrap_or_else(|| "query".to_owned()),
            name: said("name").unwrap_or_else(|| parameter.clone()),
            schema: schema::clean(found.clone()),
            required: required.contains(&parameter.as_str()),
        });
    }
    sent.sort_by(|a, b| (&a.place, &a.name).cmp(&(&b.place, &b.name)));
    let page: Value = more.get(3).and_then(text).and_then(|page| serde_json::from_str(page).ok()).unwrap_or_default();
    let words = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let webhooks = page["webhooks"].as_array().into_iter().flatten().map(|one| Event {
        name: words(&one["name"]),
        about: words(&one["about"]),
        schema: schema::clean(one["schema"].clone()),
    });
    Some(Route {
        id: name.to_owned(),
        number: match number {
            Val::Int(number) => *number,
            _ => 0,
        },
        tag: page["tag"].as_str().unwrap_or_else(|| name.split('.').next().unwrap_or(name)).to_owned(),
        about: words(&page["about"]),
        fresh: page["fresh"].as_u64(),
        webhooks: webhooks.collect(),
        method: text(method)?.to_owned(),
        path: path.to_owned(),
        stream: flag(stream)?,
        public: flag(public)?,
        once: more.first().and_then(flag).unwrap_or(false),
        allow: text(allow).map(str::to_owned),
        doc: docstring::read(text(about)?),
        in_path,
        sent,
        body,
        answer,
        told: more.get(1).and_then(text).and_then(|told| serde_json::from_str(told).ok()),
    })
}

/// The routes of the answer of `engine.routes/1`, sorted by name, path and method,
/// so the same app always gives the same files. None: an unknown form.
pub(crate) fn read(answer: &Val) -> Option<Vec<Route>> {
    let Val::List(rows) = answer else { return None };
    let mut routes: Vec<Route> = rows.iter().map(route).collect::<Option<_>>()?;
    routes.sort_by(|a, b| (&a.id, &a.path, &a.method).cmp(&(&b.id, &b.path, &b.method)));
    let mut seen = std::collections::HashSet::new();
    for route in &mut routes {
        let name = route.id.clone();
        let mut next = 2;
        while !seen.insert(route.id.clone()) {
            route.id = format!("{name}_{next}");
            next += 1;
        }
    }
    Some(routes)
}
