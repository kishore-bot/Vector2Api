//! `success=`: the status, the fixed headers, `Location` and the message of an
//! answer, read and checked once, at the start.

use http::{HeaderName, HeaderValue, StatusCode};
use pyo3::prelude::*;
use pyo3::types::{PyNone, PyString};
use v2_runtime::Piece;

use super::tools::{Tools, type_name};
use crate::errors::stop;
use crate::values::is_class;

/// Headers that the engine writes itself, or that another word of the route says.
pub(super) const ENGINE: [&str; 14] = [
    "accept-ranges", "content-encoding", "content-length", "content-range", "content-type", "date",
    "etag", "location", "server", "set-cookie", "vary", "www-authenticate", "x-content-type-options",
    "x-request-id",
];

pub(crate) struct Success {
    /// 200, 201, 202 or 204.
    pub status: StatusCode,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub location: Option<Vec<Piece>>,
    /// The message of the wrapper.
    pub message: String,
}

impl Default for Success {
    fn default() -> Self {
        Self { status: StatusCode::OK, headers: Vec::new(), location: None, message: "OK".into() }
    }
}

/// What a `Location` may name.
pub(crate) struct Names<'a, 'py> {
    /// The `{name}` parts of the path, in order.
    pub path: &'a [String],
    /// The return type of the method.
    pub answer: Option<Bound<'py, PyAny>>,
}

pub(crate) fn read<'py>(
    tools: &Tools<'py>,
    given: Option<&Bound<'py, PyAny>>,
    names: &Names<'_, 'py>,
    place: &str,
) -> PyResult<Success> {
    let Some(given) = given else { return Ok(Success::default()) };
    let words = tools.py.import("vector2.answer")?;
    let is = |name: &str| PyResult::Ok(given.get_type().is(&words.getattr(name)?));
    let (status, message) = if is("Ok")? {
        (StatusCode::OK, "OK")
    } else if is("Created")? {
        (StatusCode::CREATED, "Created")
    } else if is("Accepted")? {
        (StatusCode::ACCEPTED, "Accepted")
    } else if is("NoContent")? {
        (StatusCode::NO_CONTENT, "")
    } else {
        stop!(
            "{place}: success= takes Ok(), Created(), Accepted() or NoContent(), not {}. Write it \
             with its parentheses.",
            given.repr()?
        );
    };
    let none = names.answer.as_ref().is_none_or(|hint| hint.is_none() || is_class::<PyNone>(hint));
    if status == StatusCode::NO_CONTENT && !none {
        stop!("{place}: success=NoContent() has no body, so the method returns nothing. Write -> None.");
    }
    let message = match given.getattr_opt("message")?.filter(|one| !one.is_none()) {
        Some(text) => match text.cast::<PyString>() {
            Ok(text) => text.to_str()?.to_owned(),
            Err(_) => stop!("{place}: message= is a text"),
        },
        None => message.to_owned(),
    };
    let location = match given.getattr_opt("location")?.filter(|one| !one.is_none()) {
        Some(text) => match text.cast::<PyString>() {
            Ok(text) => Some(template(tools, text.to_str()?, names, place)?),
            Err(_) => stop!("{place}: location= is a text such as \"/tasks/{{id}}\""),
        },
        None => None,
    };
    let mut headers = Vec::new();
    for one in given.getattr("headers")?.try_iter()? {
        headers.push(header(tools, &one?, place)?);
    }
    Ok(Success { status, headers, location, message })
}

fn header(tools: &Tools<'_>, one: &Bound<'_, PyAny>, place: &str) -> PyResult<(HeaderName, HeaderValue)> {
    if !one.get_type().is(&tools.py.import("vector2.answer")?.getattr("Header")?) {
        stop!("{place}: headers= is a list of Header(name, value), and {} is not one", one.repr()?);
    }
    let name: Option<String> = one.getattr("name")?.extract()?;
    let value: Option<String> = one.getattr("value")?.extract()?;
    let (Some(name), Some(value)) = (name, value) else {
        stop!("{place}: a header of an answer needs its name and its value: Header(\"X-Kind\", \"fixed\")");
    };
    let (header, value) = match v2_core::response_header(&name, &value) {
        Ok(found) => found,
        Err(why) => stop!("{place}: the header '{name}' {why}. Change it in success=."),
    };
    // `access-control-*` comes from `[cors]`.
    if ENGINE.contains(&header.as_str()) || header.as_str().starts_with("access-control-") {
        stop!(
            "{place}: the engine writes the header '{name}' itself. Remove it from headers= \
             (Created(location=...) sets Location, and etag=True the ETag)."
        );
    }
    Ok((header, value))
}

/// `/tasks/{id}` as its parts. A name is a part of the path, or a field of the
/// answer that always has a value.
fn template<'py>(tools: &Tools<'py>, text: &str, names: &Names<'_, 'py>, place: &str) -> PyResult<Vec<Piece>> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(open) = rest.find('{') else {
            pieces.push(Piece::Text(rest.into()));
            break;
        };
        if open > 0 {
            pieces.push(Piece::Text(rest[..open].into()));
        }
        let Some((name, after)) = rest[open + 1..].split_once('}') else {
            stop!("{place}: location=\"{text}\" has a {{ without its }}");
        };
        match names.path.iter().position(|one| one == name) {
            Some(at) => pieces.push(Piece::Path(at)),
            None => {
                let outside = field(tools, names.answer.as_ref(), name, text, place)?;
                pieces.push(Piece::Field(outside.into()));
            }
        }
        rest = after;
    }
    let fixed = |piece: &Piece| match piece {
        Piece::Text(text) => text.contains('}') || HeaderValue::from_str(text).is_err(),
        _ => false,
    };
    if text.is_empty() || pieces.iter().any(fixed) {
        stop!("{place}: location=\"{text}\" is not a path or an address");
    }
    Ok(pieces)
}

/// The name that this field has in the answer, where the engine reads it.
fn field<'py>(
    tools: &Tools<'py>,
    answer: Option<&Bound<'py, PyAny>>,
    name: &str,
    text: &str,
    place: &str,
) -> PyResult<String> {
    let missing = || {
        format!(
            "{place}: location=\"{text}\" names {{{name}}}, which is neither a part of the path \
             nor a field of the answer"
        )
    };
    let Some(answer) = answer else { stop!("{}", missing()) };
    let mut class = answer.clone();
    while let Some(real) = tools.aliased(&class)? {
        class = real;
    }
    if tools.is_origin(&class, &tools.annotated)? {
        class = tools.args(&class)?.remove(0);
    }
    if !class.is_instance_of::<pyo3::types::PyType>() || !tools.is_dataclass(&class)? {
        stop!("{}", missing());
    }
    let Some(mut hint) = tools.hints(&class, place)?.get_item(name)? else {
        stop!("{}", missing());
    };
    let outside = tools.outside(name, Some(&hint), place)?;
    if tools.is_origin(&hint, &tools.annotated)? {
        hint = tools.args(&hint)?.remove(0);
    }
    let py = tools.py;
    let builtins = py.import("builtins")?;
    let mut plain = hint.is(&tools.uuid);
    for kind in ["int", "str", "bool"] {
        plain |= hint.is(&builtins.getattr(kind)?);
    }
    if !plain {
        stop!(
            "{place}: location=\"{text}\" takes {{{name}}} from {}.{name}, which must be an int, \
             str, bool or UUID that is never None",
            type_name(&class)
        );
    }
    Ok(outside)
}
