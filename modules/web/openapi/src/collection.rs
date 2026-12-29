//! What the Postman and the Bruno files share.

use serde_json::Value;

use crate::route::{Route, Sent};
use crate::schema::sample;
use crate::settings::Config;

/// The address of the app when `[openapi] server` is not set.
pub(crate) const LOCAL: &str = "http://127.0.0.1:8000";

pub(crate) fn server(config: &Config) -> &str {
    if config.server.is_empty() { LOCAL } else { &config.server }
}

/// `/orders/{id}` as both tools write it: `/orders/:id`.
pub(crate) fn colon_path(path: &str) -> String {
    let part = |part: &str| match part.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')) {
        Some(name) => format!(":{name}"),
        None => part.to_owned(),
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

/// The body to start from: the example of the docstring, else an empty shape.
pub(crate) fn body(route: &Route) -> Option<String> {
    let schema = route.body.as_ref()?;
    let value: Value = route.doc.request.clone().unwrap_or_else(|| sample(schema));
    serde_json::to_string_pretty(&value).ok()
}

/// What a person reads beside a request.
pub(crate) fn about(route: &Route) -> String {
    let mut text = route.doc.summary.clone();
    if !route.doc.description.is_empty() {
        text = format!("{text}\n\n{}", route.doc.description);
    }
    if let Some(permission) = &route.allow {
        text = format!("{text}\n\nPermission: {permission}");
    }
    text.trim().to_owned()
}

/// The routes of one tag after another, in the order of the routes.
pub(crate) fn tags(routes: &[Route]) -> Vec<(&str, Vec<&Route>)> {
    let mut tags: Vec<(&str, Vec<&Route>)> = Vec::new();
    for route in routes {
        match tags.iter_mut().find(|(tag, _)| *tag == route.tag) {
            Some((_, members)) => members.push(route),
            None => tags.push((&route.tag, vec![route])),
        }
    }
    tags
}

/// The values of the query.
pub(crate) fn query(route: &Route) -> impl Iterator<Item = &Sent> {
    route.sent.iter().filter(|one| one.place == "query")
}

/// The headers and cookies of a request as header lines `(name, needed)`: all
/// cookies are one `Cookie` header.
pub(crate) fn headers(route: &Route) -> Vec<(&str, String, bool)> {
    let of = |place: &'static str| route.sent.iter().filter(move |one| one.place == place);
    let mut lines: Vec<(&str, String, bool)> =
        of("header").map(|one| (one.name.as_str(), String::new(), one.required)).collect();
    let cookies: Vec<String> = of("cookie").map(|one| format!("{}=", one.name)).collect();
    if !cookies.is_empty() {
        lines.push(("Cookie", cookies.join("; "), of("cookie").any(|one| one.required)));
    }
    lines
}
