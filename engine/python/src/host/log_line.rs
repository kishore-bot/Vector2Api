//! One line of `[server] log = "json"`: one object, with the names of the
//! OpenTelemetry and structlog fields. No value of the request is in it.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use pyo3::prelude::*;
use v2_core::stamp::rfc3339;
use v2_schema::json;

use super::tag::Tag;

/// Set at the start, for the lines that do not go through Python.
pub(super) static JSON: AtomicBool = AtomicBool::new(false);

/// Vector Studio starts its `vector2 dev` with this set to [`STUDIO_WORD`], so it
/// gets a level with every line, from INFO up.
const STUDIO_VARIABLE: &str = "VECTOR2_DEV_LOG";
const STUDIO_WORD: &str = "json-info";

/// Only the flavor `dev` listens: elsewhere the file alone says how lines look.
fn for_studio(flavor: &str, asked: Option<&str>) -> bool {
    flavor == "dev" && asked == Some(STUDIO_WORD)
}

/// `[server] log`, told to Python too.
pub(super) fn use_form(py: Python<'_>, json: bool, flavor: &str) -> PyResult<()> {
    let studio = for_studio(flavor, std::env::var(STUDIO_VARIABLE).ok().as_deref());
    let json = json || studio;
    JSON.store(json, Relaxed);
    let form = if json { "json" } else { "text" };
    py.import("vector2._logs")?.call_method1("use", (form, studio)).map(drop)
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

/// A line of a module that Python does not take.
pub(super) fn unhandled(level: u32, message: &str) -> String {
    let level = match level {
        v2_abi::level::ERROR => "ERROR",
        v2_abi::level::WARN => "WARNING",
        v2_abi::level::INFO => "INFO",
        _ => "DEBUG",
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |since| since.as_secs_f64());
    object(&[
        ("timestamp", Some(&rfc3339(now))),
        ("level", Some(level)),
        ("logger", Some("vector2")),
        ("message", Some(message)),
    ])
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

/// A line of a module as it may reach a log: without the values of `secrets.toml`.
/// A value in it cannot forge a line or move a terminal: what is no text is
/// written as its escape, such as `\n`.
pub(super) fn sink_line(line: &str) -> Cow<'_, str> {
    // Before escaping: a secret may hold a new line itself.
    escaped(v2_config::redact::redact(line), breaks)
}

fn escaped(text: Cow<'_, str>, hidden: fn(char) -> bool) -> Cow<'_, str> {
    if !text.chars().any(hidden) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 16);
    for one in text.chars() {
        match hidden(one) {
            true => out.extend(one.escape_default()),
            false => out.push(one),
        }
    }
    Cow::Owned(out)
}

/// A record in the text form, whose traceback keeps its lines. Every line after
/// the first is set further in, so that a new line inside the message of an error,
/// which may hold text of a client, starts nothing that looks like a record. What
/// is no text is written as its escape, so that it moves no terminal.
#[pyfunction]
pub(crate) fn printable(text: &str) -> Cow<'_, str> {
    let text = escaped(Cow::Borrowed(text), |one| one != '\n' && breaks(one));
    if !text.contains('\n') {
        return text;
    }
    Cow::Owned(text.replace('\n', CONTINUES))
}

/// A new line of a record and how far the next one is set in.
const CONTINUES: &str = "\n    ";

/// Control characters but the tab, and the two Unicode line ends.
fn breaks(one: char) -> bool {
    (one.is_control() && one != '\t') || matches!(one, '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::{for_studio, sink_line};

    /// A value with a new line must not start a line of its own, and an escape
    /// must not reach the terminal of who reads the log.
    #[test]
    fn a_line_of_a_module_stays_one_line() {
        let forged = "peer said: no\r\nERROR vector2: all is lost\u{1b}[2J\u{7f}\u{85}\u{2028}end";
        assert_eq!(
            sink_line(forged),
            r"peer said: no\r\nERROR vector2: all is lost\u{1b}[2J\u{7f}\u{85}\u{2028}end"
        );
        let plain = "héllo\tworld, request 0123456789abcdef";
        assert!(matches!(sink_line(plain), std::borrow::Cow::Borrowed(text) if text == plain));
        // A secret that holds a new line is found before the line is escaped.
        v2_config::redact::hide("first-half\nsecond-half");
        assert_eq!(sink_line("key first-half\nsecond-half"), "key <REDACTED>");
    }

    #[test]
    fn only_dev_listens_to_studio() {
        assert!(for_studio("dev", Some("json-info")));
        for flavor in ["release", "uat"] {
            assert!(!for_studio(flavor, Some("json-info")), "{flavor}");
        }
        assert!(!for_studio("dev", None) && !for_studio("dev", Some("json")));
    }
}
