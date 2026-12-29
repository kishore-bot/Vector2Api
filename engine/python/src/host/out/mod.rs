//! Makes the answer of a route whose return type says more than JSON: `Html`,
//! `Text`, bytes with a media type, `Redirect`, `File` and `Reply`.

mod cookie;
mod download;
mod file;
mod open;
mod raw;
mod redirect;

use std::path::PathBuf;

use http::header::{CACHE_CONTROL, CONTENT_TYPE, LOCATION, SET_COOKIE};
use http::{HeaderValue, StatusCode};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use v2_core::Response;
use v2_security::Verified;

pub(crate) use download::DownloadOut;
pub(crate) use file::{FileAsk, FileOut};

use super::server::Handler;
use crate::bridge::encode::Encoder;
use crate::bridge::inbox::Answer;
use crate::bridge::promise::Promise;
use crate::declare::{Out, reply_header};

/// The cookies of the login modules. A `Reply` cannot set them: a handler that
/// could would sign a browser in as anyone.
const LOGIN_COOKIES: [&str; 3] = ["__Host-access", "__Host-refresh", "__Host-oidc"];

/// What `[answers]` and `[security]` say, for the check of each answer.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    pub folders: Vec<(String, PathBuf)>,
    /// Exact origins in lower case that a `Redirect` may name.
    pub redirects: Vec<String>,
    /// `[security] session_cookie`.
    pub session_cookie: Option<String>,
    /// `[auth] cookie` of the module that says who calls.
    pub login_cookie: Option<String>,
    /// The cookies of the `CookieSession` classes of the app.
    pub session_names: Vec<String>,
}

impl Rules {
    /// Whether this is the cookie of a `CookieSession`.
    pub(crate) fn sealed_cookie(&self, name: &str) -> bool {
        self.session_names.iter().any(|one| one.eq_ignore_ascii_case(name))
    }

    /// The names of the cookies that hold a login.
    pub(crate) fn login_names(&self) -> Vec<String> {
        let configured = [&self.session_cookie, &self.login_cookie].into_iter().flatten().cloned();
        LOGIN_COOKIES.iter().map(|one| (*one).to_owned()).chain(configured).collect()
    }

    pub(crate) fn login_cookie(&self, name: &str) -> bool {
        let same = |one: &str| one.eq_ignore_ascii_case(name);
        let configured = [&self.session_cookie, &self.login_cookie];
        LOGIN_COOKIES.iter().any(|one| same(one)) || configured.into_iter().flatten().any(|one| same(one))
    }
}

/// What the method returned as `@on_success` gets it: the value of a `Reply`.
pub(super) fn heard<'py>(handler: &Handler, value: Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    heard_of(handler.operation.out.as_deref(), value)
}

/// The same, by what the route says of its answers.
pub(super) fn heard_of<'py>(out: Option<&Out>, value: Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    match out {
        Some(out) if (out.reply || out.raw) && value.get_type().is(out.classes.reply.bind(value.py())) => {
            value.getattr(intern!(value.py(), "value"))
        }
        _ => Ok(value),
    }
}

/// The answer for a value of `vector2.outs`. None: it is JSON, as always.
pub(super) fn answer(
    out: &Out,
    rules: &Rules,
    encoder: &Encoder,
    promise: Option<&Promise>,
    // Kept for a route with a Download: the caller that the module is asked for.
    who: Option<&Verified>,
    value: &Bound<'_, PyAny>,
) -> PyResult<Option<Answer>> {
    let py = value.py();
    let class = value.get_type();
    let is = |one: &Py<pyo3::types::PyType>| class.is(one.bind(py));
    if out.raw {
        return Ok(Some(Answer::Full(raw::answer(out, rules, value)?)));
    }
    if let Some(media) = &out.media {
        let Ok(body) = value.cast::<PyBytes>() else {
            return Err(PyTypeError::new_err("this route answers bytes, and the method returned another value"));
        };
        return Ok(Some(full(media.clone(), body.as_bytes().to_vec())));
    }
    if out.html && is(&out.classes.html) {
        return text(value, "text/html; charset=utf-8");
    }
    if out.text && is(&out.classes.text) {
        return text(value, "text/plain; charset=utf-8");
    }
    if out.redirect && is(&out.classes.redirect) {
        let to: String = value.getattr(intern!(py, "to"))?.extract()?;
        let status: u16 = value.getattr(intern!(py, "status"))?.extract()?;
        let (status, location) = redirect::checked(&to, status, &rules.redirects)?;
        return Ok(Some(Answer::Full(Response::empty(status).header(LOCATION, location))));
    }
    if out.file && is(&out.classes.file) {
        return Ok(Some(Answer::File(Box::new(FileOut::read(value, rules)?))));
    }
    if out.download && is(&out.classes.download) {
        return Ok(Some(Answer::Download(Box::new(DownloadOut::read(value, who)?))));
    }
    if out.reply && is(&out.classes.reply) {
        return Ok(Some(Answer::Full(reply(out, rules, encoder, promise, value)?)));
    }
    Ok(None)
}

fn full(media: HeaderValue, body: Vec<u8>) -> Answer {
    Answer::Full(Response::empty(StatusCode::OK).header(CONTENT_TYPE, media).body(body))
}

fn text(value: &Bound<'_, PyAny>, media: &'static str) -> PyResult<Option<Answer>> {
    let body = value.getattr(intern!(value.py(), "body"))?;
    let body: &str = body.extract()?;
    Ok(Some(full(HeaderValue::from_static(media), body.as_bytes().to_vec())))
}

pub(super) fn reply(
    out: &Out,
    rules: &Rules,
    encoder: &Encoder,
    promise: Option<&Promise>,
    value: &Bound<'_, PyAny>,
) -> PyResult<Response> {
    let py = value.py();
    if !value.getattr(intern!(py, "media"))?.is_none() {
        return Err(PyValueError::new_err("Reply: media= is of a @raw route. This answer is JSON."));
    }
    let data = value.getattr(intern!(py, "value"))?;
    let json = match promise {
        Some(promise) => encoder.encode_promised(&data, promise),
        None => encoder.encode(&data),
    }?;
    let mut response = Response::json(json);
    let status = value.getattr(intern!(py, "status"))?;
    if !status.is_none() {
        response.status = match status.extract::<u16>()? {
            201 => StatusCode::CREATED,
            202 => StatusCode::ACCEPTED,
            other => {
                return Err(PyValueError::new_err(format!(
                    "Reply: status is 201 or 202, not {other}. Other statuses are errors, or Redirect."
                )));
            }
        };
    }
    add_parts(out, rules, value, &mut response)?;
    Ok(response)
}

/// The headers and cookies of a `Reply`, checked, put on `response`.
fn add_parts(out: &Out, rules: &Rules, value: &Bound<'_, PyAny>, response: &mut Response) -> PyResult<()> {
    let py = value.py();
    for header in value.getattr(intern!(py, "headers"))?.try_iter()? {
        let header = header?;
        if !header.get_type().is(out.classes.header.bind(py)) {
            return Err(PyTypeError::new_err("Reply: headers= is a list of Header(name, value)"));
        }
        let name: String = header.getattr(intern!(py, "name"))?.extract()?;
        let text: String = header.getattr(intern!(py, "value"))?.extract()?;
        let (name, text) = reply_header(&name, &text)?;
        response.headers.push((name, text));
    }
    let mut cookies = 0;
    for one in value.getattr(intern!(py, "cookies"))?.try_iter()? {
        let one = one?;
        if !one.get_type().is(out.classes.cookie.bind(py)) {
            return Err(PyTypeError::new_err("Reply: cookies= is a list of SetCookie(name, value)"));
        }
        let line = cookie::line(&one, rules)?;
        response.headers.push((SET_COOKIE, line));
        cookies += 1;
    }
    // A cache must not give one client the cookie of another.
    if cookies > 0 && !response.headers.iter().any(|(name, _)| *name == CACHE_CONTROL) {
        response.headers.push((CACHE_CONTROL, HeaderValue::from_static("private, no-store")));
    }
    Ok(())
}
