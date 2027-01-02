//! What `engine.routes/1` tells a module about each route of the app. The number of
//! a route is its place in the operations, the same number `engine.call/1` takes.
//! Web paths of modules have numbers after these and are not listed.

use std::sync::OnceLock;

use http::Method;
use serde_json::{Value as Json, json};
use v2_abi::{Cell, Value};
use v2_loader::Owned;
use v2_schema::{Named, Slot, Type, input_schema, schema_of};

use crate::declare::{Operation, Renames, Source};

/// One route of the app, as a module sees it.
pub(crate) struct Info {
    /// `Unit.method`, as the app names the handler.
    name: String,
    method: String,
    path: String,
    /// The route only reads: `GET`, or `QUERY` (`@query`).
    read: bool,
    stream: bool,
    /// A session: not listed and not callable. It keeps its number.
    pub(super) hidden: bool,
    public: bool,
    /// `once=True`: the route takes an `Idempotency-Key`.
    once: bool,
    /// The permission the caller must hold, if any.
    allow: Option<String>,
    /// The docstring of the handler.
    about: String,
    /// What a client sends, by the names of the handler's parameters.
    pub(super) params: Vec<Named>,
    /// The type of the answer, when it can be described.
    output: Option<Type>,
    /// The names that are others outside, of what goes in and of the answer.
    names: (Renames, Renames),
    /// The route answers HTML, text, a file, bytes or a redirect: no module may
    /// call it as a tool, only an HTTP client gets such an answer.
    pub(super) raw: bool,
    /// It takes a `CookieSession`, which only a browser has.
    pub(super) cookie: bool,
    /// A `@raw` route: the body is bytes that the handler reads.
    pub(super) takes_raw: bool,
    /// The schema of the fields of a route with a form, as JSON.
    form: Option<serde_json::Value>,
    /// `success=`, the wrapper and `errors=`, as JSON.
    answers: Option<String>,
    /// What the API page shows of the route, see [`page`].
    page: String,
    /// The JSON Schemas of the input and the answer, made at the first ask.
    schemas: OnceLock<(String, Option<String>)>,
}

/// The routes of the operations, in their order.
pub(crate) fn of<'a>(operations: impl Iterator<Item = &'a Operation>) -> Vec<Info> {
    operations
        .map(|operation| Info {
            name: operation.name.clone(),
            method: operation.method.as_str().to_owned(),
            path: operation.path.clone(),
            read: operation.method == Method::GET || operation.method.as_str() == "QUERY",
            stream: operation.streams,
            hidden: operation.session.is_some(),
            public: operation.public,
            once: operation.once,
            allow: operation.allow.clone(),
            about: operation.about.clone(),
            params: operation.params.clone(),
            output: operation.output.clone(),
            names: (operation.sent_names.clone(), operation.answer_names.clone()),
            raw: operation.out.as_ref().is_some_and(|out| !out.only_reply()),
            cookie: operation.cookies().next().is_some(),
            takes_raw: operation.out.as_ref().is_some_and(|out| out.raw),
            answers: operation.answers.as_ref().map(|answers| answers.told()),
            page: page(operation),
            form: operation.sources.iter().find_map(|source| match source {
                Source::Form(form) => Some(form.schema()["schema"].clone()),
                _ => None,
            }),
            schemas: OnceLock::new(),
        })
        .collect()
}

/// `{"tag", "about", "webhooks", "fresh"}` of one route: its unit, what it sends
/// to other servers and `fresh=` in seconds.
fn page(operation: &Operation) -> String {
    let mut page = operation.page.clone();
    if let Some(seconds) = operation.fresh {
        page.insert("fresh".into(), seconds.into());
    }
    Json::Object(page).to_string()
}

/// The list that `engine.routes/1` answers: one `[number, name, method, path, read,
/// stream, public, allow, about, input, output]` per route. `input` is JSON Schema
/// text; for a stream `output` is that of one item. NULL: no schema. With `body`
/// there is a twelfth value: the name of the parameter that is the body, or NULL.
/// With `once` a value says whether the route takes an `Idempotency-Key`, and
/// with `answers` one says what the route answers besides a 200. With `places`
/// the next one says where the values outside the path and the body are read.
/// With `page` the last one is what the API page shows of the route. With
/// `callable` the routes that `engine.call/1` refuses, because only an HTTP
/// client can use them, are not listed; the others keep their numbers.
pub(super) fn list(infos: &[Info], [body, once, answers, placed, paged, callable]: [bool; 6]) -> Vec<Owned> {
    infos
        .iter()
        .enumerate()
        .filter(|(_, info)| !info.hidden && !(callable && (info.raw || info.cookie)))
        .map(|(number, info)| {
            let (input, output) = info
                .schemas
                .get_or_init(|| (input_schema(&info.params), info.output.as_ref().map(schema_of)));
            let mut row = vec![
                Owned::Int(i64::try_from(number).unwrap_or(i64::MAX)),
                Owned::Text(info.name.clone()),
                Owned::Text(info.method.clone()),
                Owned::Text(info.path.clone()),
                Owned::Bool(info.read),
                Owned::Bool(info.stream),
                Owned::Bool(info.public),
                info.allow.clone().map_or(Owned::Null, Owned::Text),
                Owned::Text(info.about.clone()),
                Owned::Text(input.clone()),
                // Only a reader of `answers` (the API description) takes the JSON
                // side of a route that may also answer something else.
                output.clone().filter(|_| answers || !info.raw).map_or(Owned::Null, Owned::Text),
            ];
            if body {
                let found = info.params.iter().find(|param| matches!(param.slot, Slot::Body));
                row.push(found.map_or(Owned::Null, |param| Owned::Text(param.name.clone())));
            }
            if once {
                row.push(Owned::Bool(info.once));
            }
            if answers {
                row.push(info.answers.clone().map_or(Owned::Null, Owned::Text));
            }
            if placed {
                row.push(Owned::Text(places(&info.params, &info.names, info.takes_raw, info.form.as_ref())));
            }
            if paged {
                row.push(Owned::Text(info.page.clone()));
            }
            Owned::List(row)
        })
        .collect()
}

/// Where each value of the query, of a header and of a cookie is read, as JSON:
/// `{"shop": {"in": "header", "name": "X-Shop"}}`. Without it a list in the
/// query would look like a body. A field of a filter class also says `of`, the
/// parameter that holds it. `$names` has the renames of `json_names` and
/// `Json()`, as `[Python name, name outside]`, for a test client.
fn places(params: &[Named], (sent, answered): &(Renames, Renames), raw: bool, form: Option<&Json>) -> String {
    let found = params.iter().filter_map(|param| {
        let found = match &param.slot {
            Slot::Query => json!({"in": "query", "name": param.name}),
            Slot::Filter(of) => json!({"in": "query", "name": param.name, "of": of}),
            Slot::Header(wire) => json!({"in": "header", "name": wire}),
            Slot::Cookie(wire) => json!({"in": "cookie", "name": wire}),
            Slot::Path(_) | Slot::Body => return None,
        };
        Some((param.name.clone(), found))
    });
    let mut found: serde_json::Map<String, Json> = found.collect();
    // The test client sends such a route its body and headers as they are.
    // The fuzz run of the testing module makes its forms from this.
    if let Some(form) = form {
        found.insert("$form".into(), form.clone());
    }
    if raw {
        found.insert("$raw".into(), json!(true));
    }
    if !sent.pairs.is_empty() || !answered.pairs.is_empty() {
        let pairs = |names: &Renames| names.pairs.iter().map(|one| json!([one.0, one.1])).collect::<Vec<_>>();
        found.insert("$names".into(), json!({"sent": pairs(sent), "answer": pairs(answered)}));
    }
    Json::Object(found).to_string()
}

/// Whether the arguments of `engine.routes/1` hold the text `word`.
pub(super) fn asks(args: &Cell<'_>, word: &str) -> bool {
    let Value::List(items) = args.get() else {
        return false;
    };
    items.iter().any(|item| matches!(item.get(), Value::Text(text) if text == word))
}
