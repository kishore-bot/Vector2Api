//! `[door]` in module.toml: a step before and after a handler of the app. A method
//! says it wants it with `__vector_door__ = (module, options)`. A route without the
//! mark pays nothing.

use toml::{Table, Value};

use crate::error::LoadError;
use crate::manifest_routes::{REFUSED_HEADERS, RouteLimit, limit};

const KEYS: [&str; 5] = ["before", "after", "headers", "max_body", "rate"];

/// The two services of a door, and what they see of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorSpec {
    /// Asked before the handler. It lets it run, or answers instead of it.
    pub before: String,
    /// Told how the handler ended. It may add headers or replace the answer.
    pub after: String,
    /// Lowercase names of the headers that `before` gets.
    pub headers: Vec<String>,
    /// The limits of a marked route that names none of its own.
    pub max_body: Option<usize>,
    pub rate: Option<RouteLimit>,
}

/// Reads `[door]`.
///
/// # Errors
/// The table is wrong, or names a service that the module does not give.
pub fn parse(root: &Table, place: &str, gives: &[String]) -> Result<Option<DoorSpec>, LoadError> {
    let fail = |message: String| LoadError::Manifest { place: place.into(), message };
    let Some(value) = root.get("door") else { return Ok(None) };
    let table = value.as_table().ok_or_else(|| fail("door must be a [door] table".into()))?;
    if let Some(key) = table.keys().find(|key| !KEYS.contains(&key.as_str())) {
        return Err(fail(format!("[door] has {key}. Use before, after, headers, max_body or rate.")));
    }
    let service = |key: &str| {
        let name = table.get(key).and_then(Value::as_str);
        match name.filter(|name| gives.iter().any(|given| given == name)) {
            Some(name) => Ok(name.to_owned()),
            None => Err(fail(format!("[door] needs {key}: a service that the module gives"))),
        }
    };
    let headers = match table.get("headers") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .and_then(|names| names.iter().map(|name| name.as_str().map(str::to_ascii_lowercase)).collect())
            .ok_or_else(|| fail("[door] headers must be a list of texts".into()))?,
    };
    if let Some(name) = headers.iter().find(|name: &&String| REFUSED_HEADERS.contains(&name.as_str())) {
        return Err(fail(format!("[door]: {name} is never given to a module. Remove it.")));
    }
    let max_body = match table.get("max_body") {
        None => None,
        Some(value) => Some(
            value
                .as_integer()
                .and_then(|size| usize::try_from(size).ok())
                .filter(|size| *size > 0)
                .ok_or_else(|| fail("[door] max_body must be a whole number of bytes".into()))?,
        ),
    };
    let rate = match table.get("rate") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .and_then(limit)
                .ok_or_else(|| fail("[door] rate must be a text such as \"600/minute\"".into()))?,
        ),
    };
    Ok(Some(DoorSpec {
        before: service("before")?,
        after: service("after")?,
        headers,
        max_body,
        rate,
    }))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn a_door_names_two_given_services_and_no_credential() {
        let gives = ["a.before/1".to_owned(), "a.after/1".to_owned()];
        let read = |text: &str| parse(&text.parse().expect("toml"), "module.toml", &gives);
        let good = "[door]\nbefore = \"a.before/1\"\nafter = \"a.after/1\"\nheaders = [\"X-A\"]\n";
        let door = read(good).expect("valid").expect("there");
        assert_eq!(door.headers, ["x-a"]);
        assert!(read("").expect("valid").is_none());
        assert!(read("[door]\nbefore = \"a.before/1\"\n").is_err());
        assert!(read(&format!("{good}rate = \"0/minute\"\n")).is_err());
        assert!(read("[door]\nbefore = \"a.before/1\"\nafter = \"a.after/1\"\nheaders = [\"cookie\"]\n").is_err());
    }
}
