//! What the engine and a client would send.

use v2_sdk::Val;

use crate::catalogue::{Catalogue, rows};
use crate::http::{Caller, Request};
use crate::settings::Config;

/// Pairs as the engine sends them: an array as a list. A value that starts with
/// `[` is written here as JSON.
pub(super) fn config(pairs: &[(&str, &str)]) -> Result<Config, v2_sdk::Error> {
    let value = |text: &str| match serde_json::from_str::<Vec<String>>(text) {
        Ok(items) if text.starts_with('[') => Val::list(items.into_iter().map(Val::Text)),
        _ => Val::from(text),
    };
    Config::from_pairs(pairs.iter().map(|(key, text)| ((*key).to_owned(), value(text))).collect())
}

pub(super) struct Route {
    pub name: &'static str,
    pub read: bool,
    pub stream: bool,
    pub public: bool,
    pub allow: Option<&'static str>,
}

pub(super) fn route(name: &'static str, read: bool, allow: Option<&'static str>) -> Route {
    Route { name, read, stream: false, public: false, allow }
}

/// The answer of `engine.routes/1` for these routes.
pub(super) fn answer(routes: &[Route]) -> Val {
    let row = |(number, route): (usize, &Route)| {
        Val::list([
            Val::from(number as i64),
            Val::from(route.name),
            Val::from("GET"),
            Val::from("/x"),
            Val::from(route.read),
            Val::from(route.stream),
            Val::from(route.public),
            route.allow.map_or(Val::Null, Val::from),
            Val::from("Reads \"x\"."),
            Val::from(r#"{"type":"object","properties":{}}"#),
            Val::from(r#"{"type":"array"}"#),
        ])
    };
    Val::list(routes.iter().enumerate().map(row))
}

/// The tools `Orders.get` (needs `orders.read`) and the write `Orders.cancel`.
pub(super) fn catalogue() -> Catalogue {
    let config = config(&[("tools", r#"["Orders.get"]"#), ("writes", r#"["Orders.cancel"]"#)]).expect("settings");
    let answer = answer(&[
        route("Orders.get", true, Some("orders.read")),
        route("Orders.cancel", false, None),
    ]);
    Catalogue::new(&config, &rows(&answer).expect("rows")).expect("catalogue")
}

pub(super) fn caller(permissions: &[&'static str]) -> Caller<'static> {
    Caller { handle: 7, permissions: permissions.to_vec() }
}

pub(super) const JSON_HEADERS: [(&str, &str); 2] =
    [("content-type", "application/json"), ("accept", "application/json, text/event-stream")];

pub(super) fn request<'a>(headers: &[(&'a str, &'a str)], body: &'a str) -> Request<'a> {
    Request { headers: headers.to_vec(), caller: Some(caller(&["orders.read"])), body: body.as_bytes() }
}
