//! The C23 and C++26 kernels, exposed for tests.

use pyo3::exceptions::{PyOverflowError, PyRuntimeError};
use pyo3::prelude::*;
use v2_core::profile::{self, Checkpoint};

#[pyfunction]
fn abi_version() -> (u16, u16) {
    v2_native::abi_version()
}

#[pyfunction]
fn checked_bytes(count: usize, elem_size: usize) -> PyResult<usize> {
    profile::checkpoint(Checkpoint::KernelBoundary);
    v2_native::checked_bytes(count, elem_size).map_err(|e| match e {
        v2_native::Error::Overflow => PyOverflowError::new_err(e.to_string()),
        other => PyRuntimeError::new_err(other.to_string()),
    })
}

#[pyfunction]
fn cpp_json_first_escape(data: &[u8]) -> PyResult<usize> {
    profile::checkpoint(Checkpoint::KernelBoundary);
    v2_native::json_first_escape(data).map_err(|e| PyRuntimeError::new_err(e.to_string()))
}

#[pyfunction]
fn rust_json_first_escape(data: &[u8]) -> usize {
    v2_native::json_first_escape_fallback(data)
}

pub(crate) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(abi_version, m)?)?;
    m.add_function(wrap_pyfunction!(checked_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(cpp_json_first_escape, m)?)?;
    m.add_function(wrap_pyfunction!(rust_json_first_escape, m)?)
}
