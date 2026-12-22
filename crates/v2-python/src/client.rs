//! The HTTP/3 client for `vector call`.

use std::path::PathBuf;
use std::time::Duration;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

/// Status, headers and body.
type Answer<'py> = (u16, Vec<(String, String)>, Bound<'py, PyBytes>);

/// Sends one request and waits for the whole answer. Blocks this thread.
#[pyfunction]
#[pyo3(signature = (method, url, headers, body, ca, timeout, *, max_body_bytes=None))]
#[allow(clippy::too_many_arguments)] // Python bridge.
pub(crate) fn call<'py>(
    py: Python<'py>,
    method: &str,
    url: &str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    ca: Option<PathBuf>,
    timeout: f64,
    max_body_bytes: Option<usize>,
) -> PyResult<Answer<'py>> {
    let bad = |e: &dyn std::fmt::Display| PyValueError::new_err(e.to_string());
    let limit = Duration::try_from_secs_f64(timeout).map_err(|e| bad(&e))?;
    let mut request = http::Request::builder().method(method).uri(url);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let request = request.body(body.into()).map_err(|e| bad(&e))?;
    let answer = py.detach(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async move {
                match max_body_bytes {
                    Some(maximum) => {
                        v2_transport::call_bounded(request, ca.as_deref(), limit, maximum).await
                    }
                    None => v2_transport::call(request, ca.as_deref(), limit).await,
                }
            })
    })?;
    let headers = answer
        .headers()
        .iter()
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            (name.to_string(), value)
        })
        .collect();
    Ok((
        answer.status().as_u16(),
        headers,
        PyBytes::new(py, answer.body()),
    ))
}
