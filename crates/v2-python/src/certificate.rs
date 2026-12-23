//! The certificate of `vector dev`. `vector2-server` makes it with the same code.

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;

type Day = (i32, u8, u8);

/// A new key and a certificate for it that it signed itself, both as PEM.
#[pyfunction]
pub(crate) fn dev_certificate(
    names: Vec<String>,
    first: Day,
    last: Day,
) -> PyResult<(String, String)> {
    v2_transport::dev_certificate(names, first, last)
        .map_err(|e| PyRuntimeError::new_err(e.to_string()))
}
