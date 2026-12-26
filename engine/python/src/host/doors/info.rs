//! What `engine.routes/1` tells a module about each route of the app. The number of
//! a route is its place in the operations, the same number `engine.call/1` takes.

use http::Method;
use v2_loader::Owned;

use crate::declare::Operation;

/// One route of the app, as a module sees it.
#[derive(Clone, Debug)]
pub(crate) struct Info {
    /// `Unit.method`, as the app names the handler.
    pub name: String,
    pub method: String,
    pub path: String,
    /// The route only reads: `GET`, or `QUERY` (`@query`).
    pub read: bool,
    pub stream: bool,
    pub public: bool,
    /// The permission the caller must hold, if any.
    pub allow: Option<String>,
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
            public: operation.public,
            allow: operation.allow.clone(),
        })
        .collect()
}

/// The list that `engine.routes/1` answers: one `[number, name, method, path, read,
/// stream, public, allow, about, input, output]` per route. `about`, `input` and
/// `output` are not filled in yet, so they are empty or NULL.
pub(crate) fn list(infos: &[Info]) -> Vec<Owned> {
    infos
        .iter()
        .enumerate()
        .map(|(number, info)| {
            Owned::List(vec![
                Owned::Int(i64::try_from(number).unwrap_or(i64::MAX)),
                Owned::Text(info.name.clone()),
                Owned::Text(info.method.clone()),
                Owned::Text(info.path.clone()),
                Owned::Bool(info.read),
                Owned::Bool(info.stream),
                Owned::Bool(info.public),
                info.allow.clone().map_or(Owned::Null, Owned::Text),
                Owned::Text(String::new()),
                Owned::Null,
                Owned::Null,
            ])
        })
        .collect()
}
