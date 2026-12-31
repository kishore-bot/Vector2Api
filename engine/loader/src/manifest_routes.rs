//! `[[routes]]` in module.toml: web paths that a module answers. The engine adds
//! them to the app like its own routes, so TLS, limits, auth and the error form
//! stay in the engine. A module says which service answers and which headers it sees.

use toml::{Table, Value};
use v2_security::guarded_name;

use crate::error::LoadError;
use crate::manifest_sessions::SessionSpec;

/// The most body bytes a module route takes when it says nothing else.
pub const DEFAULT_MAX_BODY: usize = 1 << 20;

/// Headers that a module never sees: the engine owns the credentials.
pub(crate) const REFUSED_HEADERS: [&str; 3] = ["authorization", "cookie", "dpop"];

/// The most cookies that one route may name.
const MAX_COOKIES: usize = 4;

/// `rate = "5/minute"`: requests of one caller, or of one client address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLimit {
    pub requests: u32,
    pub seconds: u32,
}

/// One web path that a module answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRoute {
    pub method: String,
    /// The last part may be `{name:*}`, which takes the rest of the path.
    pub path: String,
    /// `mount = "KEY"`: the route hangs under the path that the key `KEY` of the
    /// module's section names, and under the one of each `[module.NAME]`.
    pub mount: Option<String>,
    /// `body = "flow"`: the service reads the body in pieces with `engine.body/1`.
    pub body_flow: bool,
    /// `trailers = true`: a body flow may end with one item `[[name, value]...]`.
    pub trailers: bool,
    /// The name of that `[module.NAME]`; "" for the section. Set at startup.
    pub entry: String,
    /// The module of the route. Set at startup.
    pub module: String,
    /// The service that answers, for example `mcp.http/1`. A service of the module.
    pub service: String,
    /// Lowercase names of the headers that the service gets, in the order given.
    pub headers: Vec<String>,
    /// True: also without a caller. A wrong token then gives the service no caller.
    pub public: bool,
    pub max_body: usize,
    /// The cookies whose values the service gets.
    pub cookies: Vec<String>,
    /// The answer may set guarded cookies. True also when `cookies` is not empty.
    pub sets_cookies: bool,
    /// The service gets the address of the client.
    pub client: bool,
    /// `dpop = true`: the route gives tokens. The engine checks the DPoP proof of
    /// a request and the service gets the pair `dpop:jkt`.
    pub dpop: bool,
    /// `fresh = "5m"`: the login of the caller is at most this many seconds old.
    pub fresh: Option<u32>,
    pub rate: Option<RouteLimit>,
    /// Set for a `[[sessions]]` table: a `GET` that only opens a live session.
    pub session: Option<SessionSpec>,
}

const KEYS: [&str; 15] = [
    "method", "path", "service", "headers", "public", "max_body", "cookies", "sets_cookies", "client", "rate",
    "mount", "body", "trailers", "dpop", "fresh",
];

/// Reads route tables that a module made at the start, by the same rules.
///
/// # Errors
/// A table is wrong, or names a service that the module does not give.
pub fn made(items: Vec<Value>, module: &str, gives: &[String]) -> Result<Vec<WebRoute>, LoadError> {
    let mut root = Table::new();
    root.insert("routes".into(), Value::Array(items));
    parse(&root, module, gives, true)
}

/// Reads every `[[routes]]` table of `root`. A module that gives no service and
/// has a library may not have routes that name a service it does not give.
///
/// # Errors
/// A table is wrong, names a service that the module does not give, or is in a module
/// without a library.
pub fn parse(root: &Table, place: &str, gives: &[String], library: bool) -> Result<Vec<WebRoute>, LoadError> {
    let fail = |message: String| LoadError::Manifest {
        place: place.into(),
        message,
    };
    let Some(value) = root.get("routes") else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = value else {
        return Err(fail("routes must be [[routes]] tables".into()));
    };
    if !library && !items.is_empty() {
        return Err(fail(
            "library = false, but [[routes]] is set. A module without a library answers no path; remove the routes.".into(),
        ));
    }
    items
        .iter()
        .enumerate()
        .map(|(at, item)| one(item, at + 1, gives, &fail))
        .collect()
}

fn one(item: &Value, number: usize, gives: &[String], fail: &impl Fn(String) -> LoadError) -> Result<WebRoute, LoadError> {
    let table = item
        .as_table()
        .ok_or_else(|| fail(format!("routes {number} must be a [[routes]] table")))?;
    if let Some(key) = table.keys().find(|key| !KEYS.contains(&key.as_str())) {
        return Err(fail(format!(
            "routes {number} has {key}, which is not a route setting. Use method, path, service, headers, public, max_body, cookies, sets_cookies, client, rate, mount, body, trailers, dpop or fresh."
        )));
    }
    let text = |key: &str| -> Result<String, LoadError> {
        table
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| fail(format!("routes {number} needs {key} as a text")))
    };
    let method = text("method")?.to_ascii_uppercase();
    let path = text("path")?;
    let service = text("service")?;
    if !path_ok(&path) {
        return Err(fail(format!(
            "routes {number}: path {path} must start with / and have no {{ }}, ? or #. Only its last part may be {{name:*}}"
        )));
    }
    let mount = match table.get("mount") {
        None => None,
        Some(_) => Some(text("mount")?),
    };
    if service.starts_with("engine.") || !gives.contains(&service) {
        return Err(fail(format!(
            "routes {number}: service {service} is not given by this module. Add it to gives, or name another service."
        )));
    }
    let headers = match table.get("headers") {
        None => Vec::new(),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| {
                let name = name.as_str().ok_or_else(|| fail(format!("routes {number}: headers must be texts")))?;
                let name = name.to_ascii_lowercase();
                if REFUSED_HEADERS.contains(&name.as_str()) {
                    return Err(fail(format!("routes {number}: {name} is never given to a module. Remove it.")));
                }
                Ok(name)
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(fail(format!("routes {number}: headers must be a list of texts"))),
    };
    let flag = |key: &str| -> Result<bool, LoadError> {
        match table.get(key) {
            None => Ok(false),
            Some(value) => value
                .as_bool()
                .ok_or_else(|| fail(format!("routes {number}: {key} must be true or false"))),
        }
    };
    let body_flow = match table.get("body") {
        None => false,
        Some(value) if value.as_str() == Some("flow") && method != "GET" && method != "HEAD" => true,
        Some(_) => {
            return Err(fail(format!(
                "routes {number}: body may only be \"flow\", on a route that takes a body"
            )));
        }
    };
    let public = flag("public")?;
    let client = flag("client")?;
    let fresh = match table.get("fresh") {
        None => None,
        Some(_) if public => {
            return Err(fail(format!("routes {number}: use either public = true or fresh, because a login needs a caller")));
        }
        Some(value) => Some(value.as_str().and_then(v2_core::login_age).ok_or_else(|| {
            fail(format!("routes {number}: fresh is a time such as \"5m\" or \"1h\" (s, m, h or d, at most 30d)"))
        })?),
    };
    let cookies = cookies(table, number, fail)?;
    let sets_cookies = flag("sets_cookies")? || !cookies.is_empty();
    let rate = match table.get("rate") {
        None => None,
        Some(value) => Some(value.as_str().and_then(limit).ok_or_else(|| {
            fail(format!("routes {number}: rate must be a text such as \"5/minute\", \"5/second\" or \"5/hour\""))
        })?),
    };
    let max_body = match table.get("max_body") {
        None => DEFAULT_MAX_BODY,
        Some(value) => value
            .as_integer()
            .and_then(|size| usize::try_from(size).ok())
            .filter(|size| *size > 0)
            .ok_or_else(|| fail(format!("routes {number}: max_body must be a whole number of bytes")))?,
    };
    Ok(WebRoute {
        method,
        path,
        mount,
        body_flow,
        trailers: flag("trailers")?,
        entry: String::new(),
        module: String::new(),
        service,
        headers,
        public,
        max_body,
        cookies,
        sets_cookies,
        client,
        dpop: flag("dpop")?,
        fresh,
        rate,
        session: None,
    })
}

/// Starts with `/`, and `{...}` only as a last part `{name:*}`.
fn path_ok(path: &str) -> bool {
    let fixed = match path.rsplit_once('/') {
        Some((head, last)) if last.starts_with('{') && last.ends_with(":*}") => {
            let name = &last[1..last.len() - 3];
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return false;
            }
            head
        }
        _ => path,
    };
    path.starts_with('/') && !fixed.contains(['{', '}', '?', '#'])
}

fn cookies(table: &Table, number: usize, fail: &impl Fn(String) -> LoadError) -> Result<Vec<String>, LoadError> {
    let wrong = || {
        fail(format!(
            "routes {number}: cookies must be a list of up to {MAX_COOKIES} different names that start with __Host- or __Secure-"
        ))
    };
    let Some(value) = table.get("cookies") else {
        return Ok(Vec::new());
    };
    let items = value.as_array().filter(|items| items.len() <= MAX_COOKIES).ok_or_else(wrong)?;
    let mut names: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        let name = item.as_str().filter(|name| guarded_name(name)).ok_or_else(wrong)?;
        if names.iter().any(|known| known == name) {
            return Err(wrong());
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

pub(crate) fn limit(text: &str) -> Option<RouteLimit> {
    let (requests, unit) = text.split_once('/')?;
    let seconds = match unit {
        "second" => 1,
        "minute" => 60,
        "hour" => 3600,
        _ => return None,
    };
    let requests = requests.parse().ok().filter(|requests| *requests > 0)?;
    Some(RouteLimit { requests, seconds })
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn table(text: &str) -> toml::Table {
        text.parse().expect("valid TOML")
    }

    #[test]
    fn a_made_route_is_checked_like_a_written_one() {
        let gives = ["a.web/1".to_owned()];
        let made = |text: &str| {
            let route = toml::Value::Table(table(text));
            super::made(vec![route], "a", &gives)
        };
        let good = "method = \"POST\"\npath = \"/a\"\nservice = \"a.web/1\"\ntrailers = true\n";
        assert!(made(good).expect("valid")[0].trailers);
        assert!(made("method = \"POST\"\npath = \"/a/{id}\"\nservice = \"a.web/1\"\n").is_err());
        assert!(made("method = \"POST\"\npath = \"/a\"\nservice = \"b.web/1\"\n").is_err());
    }

    #[test]
    fn reads_a_route_and_refuses_credentials_and_unknown_services() {
        let gives = ["mcp.http/1".to_owned()];
        let good = table("[[routes]]\nmethod = \"post\"\npath = \"/mcp\"\nservice = \"mcp.http/1\"\nheaders = [\"Origin\", \"accept\"]\n");
        let found = parse(&good, "module.toml", &gives, true).expect("valid");
        assert_eq!(found[0].method, "POST");
        assert_eq!(found[0].headers, ["origin", "accept"]);
        assert!(!found[0].public);
        let bad_header = table("[[routes]]\nmethod = \"GET\"\npath = \"/x\"\nservice = \"mcp.http/1\"\nheaders = [\"cookie\"]\n");
        assert!(parse(&bad_header, "module.toml", &gives, true).is_err());
        let unknown = table("[[routes]]\nmethod = \"GET\"\npath = \"/x\"\nservice = \"other/1\"\n");
        assert!(parse(&unknown, "module.toml", &gives, true).is_err());
        let more = table("[[routes]]\nmethod = \"POST\"\npath = \"/x\"\nservice = \"mcp.http/1\"\ncookies = [\"__Host-r\"]\nclient = true\nrate = \"5/minute\"\n");
        let found = parse(&more, "module.toml", &gives, true).expect("valid");
        assert!(found[0].sets_cookies && found[0].client);
        assert_eq!(found[0].rate, Some(super::RouteLimit { requests: 5, seconds: 60 }));
        for wrong in ["cookies = [\"r\"]", "cookies = [\"__Host-a\", \"__Host-a\"]", "rate = \"0/minute\"", "rate = \"5/day\"", "client = 1"] {
            let text = format!("[[routes]]\nmethod = \"GET\"\npath = \"/x\"\nservice = \"mcp.http/1\"\n{wrong}\n");
            assert!(parse(&table(&text), "module.toml", &gives, true).is_err(), "{wrong}");
        }
        let fresh = "[[routes]]\nmethod = \"DELETE\"\npath = \"/x\"\nservice = \"mcp.http/1\"\nfresh = \"5m\"\n";
        assert_eq!(parse(&table(fresh), "module.toml", &gives, true).expect("valid")[0].fresh, Some(300));
        for wrong in [format!("{fresh}public = true\n"), fresh.replace("5m", "5"), fresh.replace("\"5m\"", "300")] {
            assert!(parse(&table(&wrong), "module.toml", &gives, true).is_err(), "{wrong}");
        }
        for (path, good) in [("/a/{rest:*}", true), ("/{f:*}", true), ("/a/{id}", false), ("/{f:*}/a", false), ("/{:*}", false)] {
            let text = format!("[[routes]]\nmethod = \"GET\"\npath = \"{path}\"\nservice = \"mcp.http/1\"\n");
            assert_eq!(parse(&table(&text), "module.toml", &gives, true).is_ok(), good, "{path}");
        }
        let route = "[[routes]]\npath = \"/x\"\nservice = \"mcp.http/1\"\nbody = \"flow\"\nmount = \"path\"\n";
        let post = parse(&table(&format!("{route}method = \"POST\"\n")), "module.toml", &gives, true).expect("valid");
        assert!(post[0].body_flow && post[0].mount.as_deref() == Some("path"));
        assert!(parse(&table(&format!("{route}method = \"GET\"\n")), "module.toml", &gives, true).is_err());
        let no_library = table("[[routes]]\nmethod = \"GET\"\npath = \"/x\"\nservice = \"mcp.http/1\"\n");
        assert!(parse(&no_library, "module.toml", &gives, false).is_err());
    }
}
