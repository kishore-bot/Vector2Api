//! Where the web paths of modules go: the `path` of a module's section in
//! vector.toml, and the check against the app's own paths. All of it at startup.

use http::Method;
use pyo3::PyResult;
use toml::{Table, Value};
#[cfg(test)]
use v2_loader::SessionSpec;
use v2_loader::WebRoute;

use crate::errors::stop;

/// The routes of module `name` as the app serves them, from its section in
/// vector.toml. A route with `mount` hangs under each path that names it. Other
/// routes move to the `path` of the section, when they all have one path; a
/// module whose routes have several paths keeps them, and `path` is its own
/// setting. A session keeps its path: it is another door than the routes.
pub(crate) fn placed(name: &str, routes: Vec<WebRoute>, section: Option<&Table>) -> PyResult<Vec<WebRoute>> {
    let mut found = Vec::with_capacity(routes.len());
    let (mounted, mut plain): (Vec<_>, Vec<_>) = routes.into_iter().partition(|route| route.mount.is_some());
    let path = section.and_then(|table| table.get("path"));
    let sessions: Vec<_> = plain.extract_if(.., |route| route.session.is_some()).collect();
    let one_path = plain.first().is_some_and(|first| plain.iter().all(|route| route.path == first.path));
    if let Some(path) = path.filter(|_| one_path) {
        let path = literal(name, "path", path)?;
        for route in &mut plain {
            route.path = path.to_owned();
        }
    }
    found.append(&mut plain);
    found.extend(sessions);
    for route in mounted {
        let key = route.mount.clone().unwrap_or_default();
        let Some(section) = section else { continue };
        if let Some(value) = section.get(&key) {
            found.push(under(&route, literal(name, &key, value)?, ""));
        }
        for (entry, value) in section {
            // A sub-table with a `kind` is an entry of another module.
            let Some(table) = value.as_table().filter(|table| !table.contains_key("kind")) else { continue };
            let place = format!("{name}.{entry}");
            if let Some(value) = table.get(&key) {
                found.push(under(&route, literal(&place, &key, value)?, entry));
            }
        }
    }
    for route in &mut found {
        route.module = name.to_owned();
    }
    Ok(found)
}

/// A path of vector.toml: no `{}` and, for a mount, not `/` alone.
fn literal<'a>(place: &str, key: &str, value: &'a Value) -> PyResult<&'a str> {
    let plain = |path: &&str| {
        v2_runtime::valid_path(path) && !path.contains('{') && (path.len() > 1 && !path.ends_with('/') || *path == "/")
    };
    match value.as_str().filter(plain) {
        Some(path) => Ok(path),
        None => stop!(
            "vector.toml [{place}] {key} must be a plain path, such as \"/{place}\", without {{ }}, ?, #, % or / at the end."
        ),
    }
}

fn under(route: &WebRoute, mount: &str, entry: &str) -> WebRoute {
    let mount = mount.trim_end_matches('/');
    let mut placed = route.clone();
    placed.path = match &*route.path {
        "/" if !mount.is_empty() => mount.to_owned(),
        path => format!("{mount}{path}"),
    };
    placed.entry = entry.to_owned();
    placed
}

/// Whether one request path could fit both patterns.
fn overlaps(first: &str, second: &str) -> bool {
    let rest = |part: &str| part.starts_with('{') && part.ends_with(":*}");
    let (mut first, mut second) = (first.split('/'), second.split('/'));
    loop {
        match (first.next(), second.next()) {
            (None, None) => return true,
            (Some(one), Some(other)) => {
                if rest(one) || rest(other) {
                    return true;
                }
                let param = |part: &str| part.starts_with('{');
                let fits = match (param(one), param(other)) {
                    (false, false) => one == other,
                    (true, false) => !other.is_empty(),
                    (false, true) => !one.is_empty(),
                    (true, true) => true,
                };
                if !fits {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Whether two routes could take one request. A pattern with a rest meets every
/// method: a fixed path below it would else turn the others into a 405.
fn meet(method: &str, path: &str, other_method: &str, other_path: &str) -> bool {
    let read = |method: &str| if method == "HEAD" { "GET".to_owned() } else { method.to_owned() };
    let rest = path.ends_with(":*}") || other_path.ends_with(":*}");
    (rest || read(method) == read(other_method)) && overlaps(path, other_path)
}

/// Refuses what the app cannot run: a web path that the app's router already
/// answers, two module routes with one method and path, or a route that needs a
/// caller when the app has nothing that says who calls. `app` is each route of the app as
/// `(method, path, handler)`.
pub(crate) fn check(specs: &[WebRoute], app: &[(&Method, &str, &str)], no_callers: bool) -> PyResult<()> {
    if specs.is_empty() {
        return Ok(());
    }
    for (at, spec) in specs.iter().enumerate() {
        let taken = app.iter().find(|(method, path, _)| meet(&spec.method, &spec.path, method.as_str(), path));
        if let Some((method, path, handler)) = taken {
            stop!(
                "the module route {} {} of {} meets {method} {path} of {handler}. Give one of them another path.",
                spec.method,
                spec.path,
                spec.module
            );
        }
        for one in &specs[..at] {
            if one.path == spec.path && one.method == spec.method {
                stop!("{} {} is declared by {} and by {}. Give one of them another path.", spec.method, spec.path, one.module, spec.module);
            }
            // The mounts of one module may lie inside each other: the closest wins.
            if one.module != spec.module && meet(&one.method, &one.path, &spec.method, &spec.path) {
                stop!(
                    "the module routes {} of {} and {} of {} meet. Give one of them another path.",
                    one.path,
                    one.module,
                    spec.path,
                    spec.module
                );
            }
        }
        if !spec.public && no_callers {
            stop!(
                "the module route {} {} needs a known caller, but the app has no tokens and no module \
                 that says who calls. Pass tokens in dev, or set public = true on the route.",
                spec.method,
                spec.path
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mount_hangs_under_the_section_and_each_entry() {
        let route = |path: &str| WebRoute {
            method: "GET".into(),
            path: path.into(),
            mount: Some("path".into()),
            body_flow: false,
            trailers: false,
            entry: String::new(),
            module: String::new(),
            service: "a.web/1".into(),
            headers: Vec::new(),
            public: true,
            max_body: 1,
            cookies: Vec::new(),
            sets_cookies: false,
            client: true,
            dpop: false,
            fresh: None,
            rate: None,
            session: None,
        };
        let section: Table = "path = \"/a\"\n[docs]\npath = \"/a/docs\"\n[db]\nkind = \"x\"\npath = \"/no\"\n"
            .parse()
            .expect("toml");
        let found = placed("m", vec![route("/{f:*}"), route("/")], Some(&section)).expect("placed");
        let found: Vec<_> = found.iter().map(|route| (&*route.path, &*route.entry)).collect();
        let want = [("/a/{f:*}", ""), ("/a/docs/{f:*}", "docs"), ("/a", ""), ("/a/docs", "docs")];
        assert_eq!(found, want);
        assert!(placed("m", vec![route("/{f:*}")], None).expect("placed").is_empty());

        let alone = |session| WebRoute { mount: None, session, ..route("/live") };
        let spec = SessionSpec { allow: None, text: true, binary: true, max_message: None, protocols: Vec::new() };
        let path = |one: WebRoute| placed("m", vec![one], Some(&section)).expect("placed")[0].path.clone();
        assert_eq!((path(alone(None)), path(alone(Some(spec)))), ("/a".to_owned(), "/live".to_owned()));
    }

    #[test]
    fn a_rest_meets_what_lies_below_it() {
        for (one, other, met) in [
            ("/a/{rest:*}", "/a/b/c", true),
            ("/a/{rest:*}", "/a", false),
            ("/a/{rest:*}", "/b/c", false),
            ("/{id}", "/mcp", true),
            ("/a/{id}/x", "/a/b/y", false),
            ("/files", "/files/share", false),
        ] {
            assert_eq!(overlaps(one, other), met, "{one} {other}");
            assert_eq!(overlaps(other, one), met, "{other} {one}");
        }
        assert!(meet("HEAD", "/x", "GET", "/x"));
        assert!(!meet("POST", "/x", "GET", "/x"));
        assert!(meet("GET", "/a/{f:*}", "POST", "/a/x"));
    }
}
