//! `[[sessions]]` in module.toml: live sessions that a module serves. Each one
//! becomes a `GET` route that only answers an upgrade, so it passes the same
//! checks as `[[routes]]`. The engine does the handshake and the frames; the
//! service is called once for each session and runs as long as it.

use toml::{Table, Value};

use crate::error::LoadError;
use crate::manifest_routes::{REFUSED_HEADERS, WebRoute};

/// The most `protocols` of one session.
const MAX_PROTOCOLS: usize = 8;

const KEYS: [&str; 8] = ["path", "service", "headers", "public", "allow", "messages", "max_message", "protocols"];

/// What a session takes, beside the path and the service of its route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSpec {
    /// The permission that the caller needs.
    pub allow: Option<String>,
    /// The client may send text messages.
    pub text: bool,
    /// The client may send binary messages.
    pub binary: bool,
    /// The largest message of the client. None: `[limits] max_body_bytes`.
    pub max_message: Option<usize>,
    /// The `Sec-WebSocket-Protocol` names that the module knows.
    pub protocols: Vec<String>,
}

/// Reads every `[[sessions]]` table of `root`.
///
/// # Errors
/// A table is wrong, names a service that the module does not give, or is in a
/// module without a library.
pub fn parse(root: &Table, place: &str, gives: &[String], library: bool) -> Result<Vec<WebRoute>, LoadError> {
    let fail = |message: String| LoadError::Manifest { place: place.into(), message };
    let Some(value) = root.get("sessions") else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = value else {
        return Err(fail("sessions must be [[sessions]] tables".into()));
    };
    if !library && !items.is_empty() {
        return Err(fail("library = false, but [[sessions]] is set. A module without a library serves no session; remove them.".into()));
    }
    items
        .iter()
        .enumerate()
        .map(|(at, item)| one(item, at + 1, gives).map_err(|why| fail(format!("sessions {}: {why}", at + 1))))
        .collect()
}

fn one(item: &Value, number: usize, gives: &[String]) -> Result<WebRoute, String> {
    let table = item.as_table().ok_or_else(|| format!("{number} is not a [[sessions]] table"))?;
    if let Some(key) = table.keys().find(|key| !KEYS.contains(&key.as_str())) {
        return Err(format!("{key} is not a session setting. Use {}.", KEYS.join(", ")));
    }
    let text = |key: &str| -> Result<String, String> {
        table.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("needs {key} as a text"))
    };
    let path = text("path")?;
    if !path_ok(&path) {
        return Err(format!("path {path} must start with / and have no ?, # or %. A part may be {{name}}, the last one also {{name:*}}"));
    }
    let service = text("service")?;
    if service.starts_with("engine.") || !gives.contains(&service) {
        return Err(format!("service {service} is not given by this module. Add it to gives, or name another service."));
    }
    let public = match table.get("public") {
        None => false,
        Some(value) => value.as_bool().ok_or("public must be true or false")?,
    };
    let allow = match table.get("allow") {
        None => None,
        Some(_) if public => return Err("public = true lets everyone in, so allow does nothing. Remove one of them.".into()),
        Some(_) => Some(text("allow")?).filter(|name| !name.is_empty()).map(Some).ok_or("allow is empty")?,
    };
    let (text_in, binary) = match table.get("messages").map(Value::as_str) {
        None | Some(Some("text")) => (true, false),
        Some(Some("bytes")) => (false, true),
        Some(Some("both")) => (true, true),
        Some(_) => return Err("messages must be \"text\", \"bytes\" or \"both\"".into()),
    };
    let max_message = match table.get("max_message") {
        None => None,
        Some(value) => Some(
            value
                .as_integer()
                .and_then(|size| usize::try_from(size).ok())
                .filter(|size| *size > 0)
                .ok_or("max_message must be a whole number of bytes")?,
        ),
    };
    let headers = names(table, "headers")?.into_iter().map(|name| name.to_ascii_lowercase()).collect::<Vec<_>>();
    if let Some(name) = headers.iter().find(|name| REFUSED_HEADERS.contains(&name.as_str())) {
        return Err(format!("{name} is never given to a module. Remove it."));
    }
    let protocols = names(table, "protocols")?;
    if protocols.len() > MAX_PROTOCOLS || !protocols.iter().all(|name| token(name)) {
        return Err(format!("protocols must be up to {MAX_PROTOCOLS} names such as \"graphql-transport-ws\""));
    }
    Ok(WebRoute {
        method: "GET".into(),
        path,
        mount: None,
        body_flow: false,
        trailers: false,
        entry: String::new(),
        module: String::new(),
        service,
        headers,
        public,
        max_body: max_message.unwrap_or(usize::MAX),
        cookies: Vec::new(),
        sets_cookies: false,
        client: false,
        dpop: false,
        fresh: None,
        rate: None,
        session: Some(SessionSpec { allow, text: text_in, binary, max_message, protocols }),
    })
}

fn names(table: &Table, key: &str) -> Result<Vec<String>, String> {
    let wrong = || format!("{key} must be a list of texts");
    let Some(value) = table.get(key) else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(wrong)?;
    items.iter().map(|item| item.as_str().map(str::to_owned).ok_or_else(wrong)).collect()
}

/// A token of HTTP (RFC 9110), so it can go into a header.
fn token(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"!#$&'*+-.^_`|~".contains(&byte))
}

/// Starts with `/`; a part is plain, `{name}`, or at the end `{name:*}`.
fn path_ok(path: &str) -> bool {
    let named = |name: &str| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let mut parts = path.split('/').peekable();
    if parts.next() != Some("") {
        return false;
    }
    while let Some(part) = parts.next() {
        let good = match part.strip_prefix('{').and_then(|part| part.strip_suffix('}')) {
            Some(name) => match name.strip_suffix(":*") {
                Some(name) => named(name) && parts.peek().is_none(),
                None => named(name),
            },
            None => !part.contains(['{', '}', '?', '#', '%']),
        };
        if !good {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn read(extra: &str) -> Result<Vec<crate::manifest_routes::WebRoute>, crate::error::LoadError> {
        let text = format!("[[sessions]]\nservice = \"echo.session/1\"\n{extra}\n");
        let gives = ["echo.session/1".to_owned()];
        parse(&text.parse().expect("valid TOML"), "module.toml", &gives, true)
    }

    #[test]
    fn a_session_is_a_get_route_with_its_messages() {
        let found = read("path = \"/echo/{room}\"\nprotocols = [\"a.v1\"]\nmessages = \"both\"").expect("valid");
        let spec = found[0].session.as_ref().expect("a session");
        assert_eq!((found[0].method.as_str(), spec.text, spec.binary), ("GET", true, true));
        assert_eq!(spec.protocols, ["a.v1"]);
        assert_eq!(found[0].max_body, usize::MAX);
    }

    #[test]
    fn wrong_tables_are_refused() {
        for wrong in [
            "path = \"echo\"",
            "path = \"/{a:*}/b\"",
            "path = \"/a\"\npublic = true\nallow = \"x\"",
            "path = \"/a\"\nmessages = \"json\"",
            "path = \"/a\"\nmax_message = 0",
            "path = \"/a\"\nheaders = [\"Cookie\"]",
            "path = \"/a\"\nprotocols = [\"a b\"]",
            "path = \"/a\"\nrate = \"1/second\"",
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
