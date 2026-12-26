//! Where the web paths of modules go: the `path` of a module's section in
//! vector.toml, and the check against the app's own paths. All of it at startup.

use http::Method;
use pyo3::PyResult;
use v2_loader::WebRoute;
use v2_router::Router;

use crate::errors::stop;

/// Moves the routes of module `name` to the `path` of its section in vector.toml,
/// when they all have one path. `path` is None when the section has no such key,
/// and Some(None) when its value is not a text. A module whose routes have several
/// paths keeps them, and `path` is its own setting.
pub(crate) fn placed(name: &str, mut routes: Vec<WebRoute>, path: Option<Option<&str>>) -> PyResult<Vec<WebRoute>> {
    let one_path = routes.first().is_some_and(|first| routes.iter().all(|route| route.path == first.path));
    let Some(path) = path.filter(|_| one_path) else {
        return Ok(routes);
    };
    let literal = |path: &&str| v2_runtime::valid_path(path) && !path.contains('{');
    let Some(path) = path.filter(literal) else {
        stop!("vector.toml [{name}] path must be a plain path, such as \"/{name}\", without {{ }}, ?, # or %.");
    };
    for route in &mut routes {
        route.path = path.to_owned();
    }
    Ok(routes)
}

/// Refuses what the app cannot run: a web path that the app's router already
/// answers, two module routes with one method and path, or a route that needs a
/// caller when the app has nothing that says who calls. `app` is each route of the app as
/// `(method, path, handler)`.
pub(crate) fn check(specs: &[WebRoute], app: &[(&Method, &str, &str)], no_callers: bool) -> PyResult<()> {
    if specs.is_empty() {
        return Ok(());
    }
    let mut router = Router::default();
    for (at, (method, path, _)) in app.iter().enumerate() {
        router.add((*method).clone(), path, at);
    }
    for (at, spec) in specs.iter().enumerate() {
        // Found by the rules of the router, so `/{id}` and `/mcp` meet too.
        if let Some((methods, _)) = router.find(&spec.path) {
            let mine = app.iter().enumerate().find(|(at, (method, ..))| methods.find(method) == Some(*at));
            if let Some((_, (method, path, handler))) = mine {
                stop!(
                    "the module route {} {} of {} meets {method} {path} of {handler}. Give one of them \
                     another path.",
                    spec.method,
                    spec.path,
                    spec.service
                );
            }
        }
        if specs[..at].iter().any(|one| one.path == spec.path && one.method == spec.method) {
            stop!("{} {} is declared more than once by the modules in use.", spec.method, spec.path);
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
