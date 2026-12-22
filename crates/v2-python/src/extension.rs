//! Python handle to a trusted native library.

use std::path::PathBuf;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyBytes;

#[pyclass(module = "vector2._native", frozen)]
pub(crate) struct NativeExtension(v2_native::extension::NativeExtension);

#[pymethods]
impl NativeExtension {
    #[new]
    #[pyo3(signature = (path, *, trusted = false))]
    fn new(path: PathBuf, trusted: bool) -> PyResult<Self> {
        if !trusted {
            return Err(PyValueError::new_err(
                "Set trusted=True only for an approved native extension.",
            ));
        }
        let path = path
            .canonicalize()
            .map_err(|_| PyValueError::new_err("Choose an existing native library."))?;
        if !path.is_file() {
            return Err(PyValueError::new_err(
                "Choose a regular file for the native library.",
            ));
        }
        // SAFETY: trusted=True is the operator's approval for this code to
        // run with full rights in the server process.
        unsafe { v2_native::extension::NativeExtension::load(&path) }
            .map(Self)
            .map_err(|error| PyValueError::new_err(error.to_string()))
    }

    /// Transform bytes using the loaded extension. Inputs and output are bounded.
    fn call<'py>(&self, py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyBytes>> {
        let response = py
            .detach(|| self.0.call(data))
            .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
        Ok(PyBytes::new(py, &response))
    }
}
