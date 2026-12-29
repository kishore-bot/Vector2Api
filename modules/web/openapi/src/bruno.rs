//! A Bruno collection: a folder of OpenCollection files. They are written as JSON,
//! which every YAML reader takes.

use serde_json::{Value, json};

use crate::collection::{about, body, colon_path, headers, query, server, tags};
use crate::route::Route;
use crate::settings::Config;

/// One file of the collection: its path below the folder, and its text.
pub(crate) type File = (String, String);

/// A name that is safe as a file or folder on every system.
fn safe(name: &str) -> String {
    let kept = |one: char| if one.is_ascii_alphanumeric() || matches!(one, '.' | '-' | '_') { one } else { '-' };
    let made: String = name.chars().map(kept).take(100).collect();
    match made.starts_with('.') || made.is_empty() {
        true => format!("_{made}"),
        false => made,
    }
}

fn request(route: &Route, place: usize) -> Value {
    let mut params: Vec<Value> =
        route.in_path.iter().map(|(name, _)| json!({"name": name, "value": "", "type": "path"})).collect();
    params.extend(query(route).map(|one| {
        json!({"name": one.name, "value": "", "type": "query", "disabled": !one.required})
    }));
    let mut http = json!({
        "method": route.method,
        "url": format!("{{{{baseUrl}}}}{}", colon_path(&route.path)),
        "params": params,
    });
    if !route.public {
        http["auth"] = json!({"type": "bearer", "token": "{{token}}"});
    }
    let mut lines: Vec<Value> = headers(route)
        .into_iter()
        .map(|(name, value, needed)| json!({"name": name, "value": value, "disabled": !needed}))
        .collect();
    if let Some(body) = body(route) {
        lines.push(json!({"name": "Content-Type", "value": "application/json"}));
        http["body"] = json!({"type": "json", "data": body});
    }
    if !lines.is_empty() {
        http["headers"] = lines.into();
    }
    json!({"info": {"name": route.id, "type": "http", "seq": place}, "http": http, "docs": about(route)})
}

fn file(path: String, value: &Value) -> File {
    (path, format!("{value:#}\n"))
}

pub(crate) fn make(config: &Config, routes: &[Route]) -> Vec<File> {
    let root = json!({"opencollection": "1.0.0", "info": {"name": config.title}});
    let local = json!({"name": "local", "variables": [
        {"name": "baseUrl", "value": server(config)},
        // Filled in Bruno, which keeps a secret out of the files.
        {"name": "token", "secret": true},
    ]});
    let mut files = vec![file("opencollection.yml".into(), &root), file("environments/local.yml".into(), &local)];
    for (at, (tag, members)) in tags(routes).into_iter().enumerate() {
        // A unit named `environments` must not hide the folder of Bruno.
        let folder = match safe(tag) {
            name if name.eq_ignore_ascii_case("environments") => format!("{name}-unit"),
            name => name,
        };
        let info = json!({"info": {"name": tag, "type": "folder", "seq": at + 1}});
        files.push(file(format!("{folder}/folder.yml"), &info));
        for (place, route) in members.into_iter().enumerate() {
            files.push(file(format!("{folder}/{}.yml", safe(&route.id)), &request(route, place + 1)));
        }
    }
    files
}
