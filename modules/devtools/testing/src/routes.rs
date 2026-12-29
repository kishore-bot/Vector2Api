//! The routes of the app as `engine.routes/1` lists them, and how a test names
//! one: by its handler, or by method and path.

use http::Method;
use v2_router::Router;
use v2_sdk::{Error, Val};

/// One route that a module may call.
#[derive(Debug)]
pub struct Route {
    pub number: i64,
    /// `Unit.method`.
    pub name: String,
    pub method: String,
    pub path: String,
    /// JSON Schema text: one property for each parameter.
    pub input: String,
    /// The answer goes item by item, so `engine.call/1` does not give it.
    pub stream: bool,
    pub public: bool,
    pub allow: Option<String>,
    /// JSON Schema text of the answer, when its type can be described.
    pub output: Option<String>,
    /// JSON: where each value outside the path and the body is read.
    pub places: String,
}

/// The path values of a call, by the names of the pattern.
pub type PathValues = Vec<(String, String)>;

/// The routes, and the router of their paths.
pub struct Routes {
    list: Vec<Route>,
    router: Router,
}

fn unknown(message: String) -> Error {
    Error::refused("E_NOT_FOUND", message)
}

/// `[number, name, method, path, read, stream, public, allow, about, input, output, places]`.
fn route(row: Val) -> Option<Route> {
    let Val::List(cells) = row else { return None };
    let cells: [Val; 12] = cells.try_into().ok()?;
    match cells {
        [Val::Int(number), Val::Text(name), Val::Text(method), Val::Text(path), _, stream, public, allow, _, Val::Text(input), output, Val::Text(places)] => {
            let text = |value| match value {
                Val::Text(text) => Some(text),
                _ => None,
            };
            let yes = |value| matches!(value, Val::Bool(true));
            let (stream, public) = (yes(stream), yes(public));
            let (allow, output) = (text(allow), text(output));
            Some(Route { number, name, method, path, input, stream, public, allow, output, places })
        }
        _ => None,
    }
}

impl Routes {
    /// Reads the answer of `engine.routes/1`.
    ///
    /// # Errors
    /// The answer has another form.
    pub fn read(answer: Val) -> Result<Self, Error> {
        let odd = || Error::failed("routes", "engine.routes/1 answered in an unknown form. Update vector2api");
        let Val::List(rows) = answer else { return Err(odd()) };
        let list: Vec<Route> = rows.into_iter().map(|row| route(row).ok_or_else(odd)).collect::<Result<_, _>>()?;
        Ok(Self::of(list))
    }

    fn of(list: Vec<Route>) -> Self {
        let mut router = Router::default();
        for (at, one) in list.iter().enumerate() {
            if let Ok(method) = Method::from_bytes(one.method.as_bytes()) {
                // The app was made with these routes, so none clashes.
                router.add(method, &one.path, at);
            }
        }
        Self { list, router }
    }

    #[must_use]
    pub fn all(&self) -> &[Route] {
        &self.list
    }

    /// The route of a handler, `Unit.method`.
    ///
    /// # Errors
    /// No route has the name, or several have it.
    pub fn named(&self, name: &str) -> Result<&Route, Error> {
        let mut found = self.list.iter().filter(|one| one.name == name);
        match (found.next(), found.next()) {
            (Some(one), None) => Ok(one),
            (None, _) => Err(unknown(format!("{name} is not a route of this app"))),
            _ => Err(unknown(format!("several routes are named {name}. Call by path: client.get or client.post"))),
        }
    }

    /// The route of a path without its query, and the path values by name.
    ///
    /// # Errors
    /// No route answers the method and path.
    pub fn found(&self, method: &str, path: &str) -> Result<(&Route, PathValues), Error> {
        let none = || unknown(format!("no route answers {method} {path}"));
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| none())?;
        let (methods, values) = self.router.find(path).ok_or_else(none)?;
        let route = methods.find(&method).and_then(|at| self.list.get(at)).ok_or_else(none)?;
        let names = route.path.split('/').filter_map(|part| {
            let name = part.strip_prefix('{')?.strip_suffix('}')?;
            Some(name.trim_start_matches('*').split(':').next().unwrap_or_default().to_owned())
        });
        let values = names.zip(values.iter().map(|value| value.to_string())).collect();
        Ok((route, values))
    }
}
