//! One line of `[server] log = "json"`: one object, with the names of the
//! OpenTelemetry and structlog fields. No value of the request is in it.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use pyo3::prelude::*;
use v2_core::stamp::rfc3339;
use v2_schema::json;

use super::tag::Tag;

/// Set at the start, for the lines that do not go through Python.
pub(super) static JSON: AtomicBool = AtomicBool::new(false);

/// `[server] log`, told to Python too.
pub(super) fn use_form(py: Python<'_>, json: bool) -> PyResult<()> {
    JSON.store(json, Relaxed);
    let form = if json { "json" } else { "text" };
    py.import("vector2._logs")?.call_method1("use", (form,)).map(drop)
}

pub(super) fn object(fields: &[(&str, Option<&str>)]) -> String {
    let mut out = Vec::new();
    for (name, value) in fields {
        let Some(value) = value else { continue };
        out.push(if out.is_empty() { b'{' } else { b',' });
        json::write_str(&mut out, name);
        out.push(b':');
        json::write_str(&mut out, value);
    }
    out.push(b'}');
    String::from_utf8_lossy(&out).into_owned()
}

#[pyfunction]
#[pyo3(signature = (created, level, logger, message, request_id, tag, exception))]
pub(crate) fn json_line(
    created: f64,
    level: &str,
    logger: &str,
    message: &str,
    request_id: Option<&str>,
    tag: Option<&Bound<'_, Tag>>,
    exception: Option<&str>,
) -> String {
    let tag = tag.map(Bound::get);
    let trace = tag.and_then(Tag::trace);
    object(&[
        ("timestamp", Some(&rfc3339(created))),
        ("level", Some(level)),
        ("logger", Some(logger)),
        ("message", Some(message)),
        ("request_id", request_id),
        ("route", tag.map(Tag::path)),
        ("kind", tag.map(Tag::sort)),
        ("trace_id", trace.as_deref()),
        ("exception", exception),
    ])
}
