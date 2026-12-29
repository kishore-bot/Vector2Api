//! JSON of another system as a typed class, and a class as JSON: for a module
//! whose Python side calls out. Everything is read and checked in Rust.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use v2_schema::parse_foreign_json;

use super::encode::Encoder;
use crate::declare::{Tools, travel};

/// Reads JSON as one type, made once for a class.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct TypedJson {
    shape: (v2_schema::Type, crate::declare::Builder),
}

#[pymethods]
impl TypedJson {
    #[new]
    fn new(hint: Bound<'_, PyAny>) -> PyResult<Self> {
        let tools = Tools::new(hint.py())?;
        Ok(Self { shape: travel(&tools, &hint, "the type of an answer")? })
    }

    /// The value, with fields that the class does not have left out. `ValueError`
    /// names the first field that is wrong, never its value.
    fn read<'py>(&self, py: Python<'py>, json: &[u8]) -> PyResult<Bound<'py, PyAny>> {
        let data = parse_foreign_json(&self.shape.0, json).map_err(|problems| {
            let field = problems.first().map_or("", |one| &*one.field);
            PyValueError::new_err(if field.is_empty() { "it is not the expected JSON".to_owned() } else { field.to_owned() })
        })?;
        self.shape.1.data(py, &data)
    }
}

/// A typed value as JSON, as a route would answer it.
#[pyfunction]
pub(crate) fn typed_json<'py>(value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyBytes>> {
    let py = value.py();
    Ok(PyBytes::new(py, &Encoder::default().encode(value)?))
}
