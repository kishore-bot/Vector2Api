//! The return types that are not JSON: `Html`, `Text`, `File`, `Redirect`,
//! `Reply[T]` and `Annotated[bytes, Media(..)]`. Read once, at the start. What is
//! left of the type is the JSON of the route, so nothing else needs to know them.

use http::{HeaderName, HeaderValue};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyTuple, PyType};

use super::error_classes::check_header;
use super::success::ENGINE;
use super::tools::Tools;
use crate::errors::stop;
use crate::values::is_class;

/// The classes of `vector2.outs`, kept for the check of each answer.
pub(crate) struct Classes {
    pub html: Py<PyType>,
    pub text: Py<PyType>,
    pub redirect: Py<PyType>,
    pub file: Py<PyType>,
    pub download: Py<PyType>,
    pub reply: Py<PyType>,
    pub cookie: Py<PyType>,
    pub header: Py<PyType>,
}

/// What a route may answer beside its JSON.
pub(crate) struct Out {
    pub html: bool,
    pub text: bool,
    pub redirect: bool,
    pub file: bool,
    pub reply: bool,
    /// A file of `Storage`.
    pub download: bool,
    /// A `@raw` route: status, type and bytes are those of its `Reply`.
    pub raw: bool,
    /// Set for `Annotated[bytes, Media(..)]`: the returned bytes go out as they are.
    pub media: Option<HeaderValue>,
    pub classes: Classes,
}

impl Classes {
    pub(crate) fn read(py: Python<'_>) -> PyResult<Self> {
        let module = py.import("vector2.outs")?;
        let class = |name: &str| PyResult::Ok(module.getattr(name)?.cast_into::<PyType>()?.unbind());
        Ok(Self {
            html: class("Html")?,
            text: class("Text")?,
            redirect: class("Redirect")?,
            file: class("File")?,
            download: class("Download")?,
            reply: class("Reply")?,
            cookie: class("SetCookie")?,
            header: py.import("vector2.answer")?.getattr("Header")?.cast_into()?.unbind(),
        })
    }
}

impl Out {
    /// Nothing but JSON.
    pub(crate) fn none(classes: Classes) -> Self {
        Self {
            html: false,
            text: false,
            redirect: false,
            file: false,
            download: false,
            raw: false,
            reply: false,
            media: None,
            classes,
        }
    }

    /// The media types of the answers, for the API description.
    pub fn content(&self) -> Vec<String> {
        let mut found = Vec::new();
        if self.html {
            found.push("text/html; charset=utf-8".to_owned());
        }
        if self.text {
            found.push("text/plain; charset=utf-8".to_owned());
        }
        if self.file || self.download {
            found.push("application/octet-stream".to_owned());
        }
        if self.raw {
            found.push("*/*".to_owned());
        }
        if let Some(media) = &self.media {
            found.push(String::from_utf8_lossy(media.as_bytes()).into_owned());
        }
        found
    }

    /// Every answer of the route is JSON, with headers or cookies beside it.
    pub fn only_reply(&self) -> bool {
        !(self.html || self.text || self.redirect || self.file || self.download || self.raw || self.media.is_some())
    }

    /// The words of a route that do not go with these answers.
    pub fn check(&self, place: &str, share: bool, once: bool, etag: bool) -> PyResult<()> {
        if share && (self.reply || self.file || self.download) {
            stop!(
                "{place}: share=True gives one answer to many requests, and a Reply, a File or a \
                 Download can hold a cookie or the file of one of them. Remove share=True."
            );
        }
        if once && !self.only_reply() {
            stop!(
                "{place}: once=True stores the answer, and of these answers only JSON, also in a \
                 Reply, can be stored. Remove once=True, or return a DTO or Reply[DTO]."
            );
        }
        if etag && (self.file || self.download || self.redirect) {
            stop!("{place}: a File and a Download have an ETag of their own, a Redirect none. Remove etag=True.");
        }
        Ok(())
    }
}

/// A header of a `Reply`. The names that the engine writes are refused, as for
/// errors and for `success=`.
pub(crate) fn reply_header(name: &str, value: &str) -> PyResult<(HeaderName, HeaderValue)> {
    check_header(name, value)?;
    let refused = |why: &str| PyValueError::new_err(format!("Reply: the header {name:?} {why}"));
    let lower = name.to_ascii_lowercase();
    if ENGINE.contains(&lower.as_str()) || lower.starts_with("access-control-") {
        return Err(refused(
            "is written by the engine. Leave it out (cookies=, Redirect and File do these).",
        ));
    }
    v2_core::response_header(name, value).map_err(refused)
}

/// Takes the types of `vector2.outs` out of the return type of `hints`, and puts
/// back what is left (`None` when nothing is).
pub(crate) fn split<'py>(tools: &Tools<'py>, hints: &Bound<'py, PyDict>, place: &str) -> PyResult<Option<Out>> {
    let Some(mut hint) = hints.get_item("return")? else { return Ok(None) };
    while let Some(real) = tools.aliased(&hint)? {
        hint = real;
    }
    let py = tools.py;
    let mut out = Out::none(Classes::read(py)?);
    let mut members = vec![hint.clone()];
    if tools.origin(&hint)?.is_some_and(|origin| origin.is(&tools.union) || is_union_type(py, &origin)) {
        members = tools.args(&hint)?;
    }
    let count = members.len();
    let mut rest = Vec::new();
    let mut found = false;
    for member in members {
        match take(tools, &member, &mut out, place)? {
            Taken::Whole => found = true,
            Taken::Inner(inner) => {
                found = true;
                rest.push(inner);
            }
            Taken::Json => rest.push(member),
        }
    }
    if !found {
        return Ok(None);
    }
    if out.media.is_some() && count > 1 {
        stop!("{place}: Annotated[bytes, Media(..)] is the whole return type. Remove the other types.");
    }
    let left = match rest.len() {
        0 => py.None().into_bound(py),
        1 => rest.remove(0),
        _ => tools.union.get_item(PyTuple::new(py, rest)?)?,
    };
    hints.set_item("return", left)?;
    Ok(Some(out))
}

fn is_union_type(py: Python<'_>, origin: &Bound<'_, PyAny>) -> bool {
    py.import("types").and_then(|types| types.getattr("UnionType")).is_ok_and(|union| origin.is(&union))
}

enum Taken<'py> {
    /// An answer of its own.
    Whole,
    /// `Reply[T]`: `T` is JSON.
    Inner(Bound<'py, PyAny>),
    Json,
}

fn take<'py>(
    tools: &Tools<'py>,
    member: &Bound<'py, PyAny>,
    out: &mut Out,
    place: &str,
) -> PyResult<Taken<'py>> {
    let py = tools.py;
    let classes = &out.classes;
    if member.is(classes.html.bind(py)) {
        out.html = true;
    } else if member.is(classes.text.bind(py)) {
        out.text = true;
    } else if member.is(classes.redirect.bind(py)) {
        out.redirect = true;
    } else if member.is(classes.file.bind(py)) {
        out.file = true;
    } else if member.is(classes.download.bind(py)) {
        out.download = true;
    } else if member.is(classes.reply.bind(py)) {
        stop!("{place}: say what a Reply holds, such as -> Reply[TaskOut].");
    } else if member.is(classes.cookie.bind(py)) {
        stop!("{place}: a SetCookie is part of a Reply: return Reply(value, cookies=[..]).");
    } else if let Some(origin) = tools.origin(member)? {
        if origin.is(classes.reply.bind(py)) {
            out.reply = true;
            return Ok(Taken::Inner(tools.args(member)?.remove(0)));
        }
        if origin.is(&tools.annotated) {
            return annotated(tools, member, out, place);
        }
        return Ok(Taken::Json);
    } else {
        return Ok(Taken::Json);
    }
    Ok(Taken::Whole)
}

/// `Annotated[bytes, Media("image/png")]`.
fn annotated<'py>(
    tools: &Tools<'py>,
    member: &Bound<'py, PyAny>,
    out: &mut Out,
    place: &str,
) -> PyResult<Taken<'py>> {
    let py = tools.py;
    let media = py.import("vector2.outs")?.getattr("Media")?;
    let marks = member.getattr("__metadata__")?;
    for mark in marks.try_iter()? {
        let mark = mark?;
        if !mark.get_type().is(&media) {
            continue;
        }
        let inner = tools.args(member)?.remove(0);
        if !is_class::<PyBytes>(&inner) {
            stop!("{place}: Media(..) stands on bytes: -> Annotated[bytes, Media(\"image/png\")].");
        }
        let text: String = mark.getattr("type")?.extract()?;
        let Some(value) = media_type(&text) else {
            stop!("{place}: Media({text:?}) is not a media type such as \"image/png\".");
        };
        out.media = Some(value);
        return Ok(Taken::Whole);
    }
    Ok(Taken::Json)
}

/// `type/subtype`, with nothing else.
pub(crate) fn media_type(text: &str) -> Option<HeaderValue> {
    let token = |part: &str| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    let (kind, sub) = text.split_once('/')?;
    if !token(kind) || !token(sub) || text.len() > 127 {
        return None;
    }
    // The engine wraps a body whose type is exactly `application/json`.
    let text = match text.eq_ignore_ascii_case("application/json") {
        true => "application/json; charset=utf-8",
        false => text,
    };
    HeaderValue::from_str(text).ok()
}
