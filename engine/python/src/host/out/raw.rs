//! The `Reply[bytes]` of a `@raw` route: the app says the status, the type and
//! the bytes. The headers that the engine writes stay its own.

use http::header::CONTENT_TYPE;
use http::{HeaderValue, StatusCode};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use v2_core::Response;

use super::{Rules, add_parts};
use crate::declare::{Out, media_type};

pub(super) fn answer(out: &Out, rules: &Rules, value: &Bound<'_, PyAny>) -> PyResult<Response> {
    let py = value.py();
    if !value.get_type().is(out.classes.reply.bind(py)) {
        return Err(PyTypeError::new_err("a @raw route returns Reply(bytes, ..)"));
    }
    let data = value.getattr(intern!(py, "value"))?;
    let Ok(body) = data.cast::<PyBytes>() else {
        return Err(PyTypeError::new_err("Reply: the value of a @raw route is bytes"));
    };
    let status = value.getattr(intern!(py, "status"))?;
    let status: u16 = if status.is_none() { 200 } else { status.extract()? };
    // 3xx needs a Location, which only a Redirect writes.
    if !matches!(status, 200..=299 | 400..=599) {
        return Err(PyValueError::new_err(format!("Reply: status is 200-299 or 400-599, not {status}")));
    }
    let status = StatusCode::from_u16(status).map_err(|error| PyValueError::new_err(error.to_string()))?;
    let mut response = Response::empty(status);
    let media: Option<String> = value.getattr(intern!(py, "media"))?.extract()?;
    let body = body.as_bytes();
    if matches!(status, StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT) {
        if !body.is_empty() || media.is_some() {
            return Err(PyValueError::new_err(format!("Reply: a {} has no body and no media", status.as_u16())));
        }
    } else {
        let media = match &media {
            Some(text) => media_type(text).ok_or_else(|| {
                PyValueError::new_err(format!("Reply: media {text:?} is not a media type such as \"image/png\""))
            })?,
            None => HeaderValue::from_static("application/octet-stream"),
        };
        response = response.header(CONTENT_TYPE, media).body(body.to_vec());
    }
    add_parts(out, rules, value, &mut response)?;
    Ok(response)
}
