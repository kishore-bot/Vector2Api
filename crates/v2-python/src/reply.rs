//! Two bridges for the routes that opt in: a `vector2.core.reply.Reply` that a
//! handler returns becomes a response, and the request parts become the tuple
//! that Python turns into a `Request`. Other routes never reach this file.

use http::StatusCode;
use http::header::CONTENT_TYPE;
use pyo3::exceptions::PyValueError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::pybacked::PyBackedBytes;
use pyo3::types::{PyBytes, PyString, PyTuple};
use v2_core::{RawRequest, Response, response_header};

use crate::encode::Encoder;

/// The response for a `Reply`. `status` must be 200 to 599. Headers are checked
/// by `response_header`. When `body` is None the engine encodes `value` as JSON.
pub(crate) fn response(
    py: Python<'_>,
    encoder: &Encoder,
    reply: &Bound<'_, PyAny>,
) -> PyResult<Response> {
    let code: u16 = reply.getattr(intern!(py, "status"))?.extract()?;
    let status = match StatusCode::from_u16(code) {
        Ok(status) if (200..600).contains(&code) => status,
        _ => {
            return Err(PyValueError::new_err(
                "a Reply status must be from 200 to 599",
            ));
        }
    };
    let pairs: Vec<(String, String)> = reply.getattr(intern!(py, "headers"))?.extract()?;
    let mut response = Response::empty(status);
    let mut typed = false;
    for (name, value) in &pairs {
        let (name, value) = response_header(name, value)
            .map_err(|why| PyValueError::new_err(format!("header {name:?} {why}")))?;
        typed |= name == CONTENT_TYPE;
        response = response.header(name, value);
    }
    let body = reply.getattr(intern!(py, "body"))?;
    if body.is_none() {
        if code == 204 || code == 304 {
            return Err(PyValueError::new_err("a 204 or 304 Reply has no body"));
        }
        let json = encoder.encode(&reply.getattr(intern!(py, "value"))?)?;
        if !typed {
            let json_type = http::HeaderValue::from_static("application/json");
            response = response.header(CONTENT_TYPE, json_type);
        }
        return Ok(response.body(json));
    }
    let bytes: PyBackedBytes = body.extract()?;
    if (code == 204 || code == 304) && !bytes.is_empty() {
        return Err(PyValueError::new_err("a 204 or 304 Reply has no body"));
    }
    Ok(response.body(bytes.to_vec()))
}

/// `(method, path, query, headers, body)`. Headers are `(name, value)` byte
/// pairs with lower-case names, in the order they came.
pub(crate) fn request_parts<'py>(py: Python<'py>, raw: &RawRequest) -> PyResult<Bound<'py, PyAny>> {
    let mut headers = Vec::with_capacity(raw.headers.len());
    for (name, value) in raw.headers.iter() {
        let pair = [
            PyBytes::new(py, name.as_str().as_bytes()).into_any(),
            PyBytes::new(py, value.as_bytes()).into_any(),
        ];
        headers.push(PyTuple::new(py, pair)?);
    }
    let parts: Vec<Bound<'py, PyAny>> = vec![
        PyString::new(py, raw.method.as_str()).into_any(),
        PyString::new(py, &raw.path).into_any(),
        PyString::new(py, &raw.query).into_any(),
        PyTuple::new(py, headers)?.into_any(),
        PyBytes::new(py, &raw.body).into_any(),
    ];
    Ok(PyTuple::new(py, parts)?.into_any())
}
