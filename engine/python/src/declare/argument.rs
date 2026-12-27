//! A path, query, header or cookie parameter on its way to Python.

use pyo3::prelude::*;
use pyo3::types::PyList;
use v2_schema::{Data, Value};

use super::build::Builder;

pub(crate) struct Argument {
    pub(super) builder: Builder,
    /// Used as it is, when the parameter was not sent.
    pub(super) default: Option<Py<PyAny>>,
}

impl Argument {
    pub fn parts(&self) -> (&Builder, Option<&Py<PyAny>>) {
        (&self.builder, self.default.as_ref())
    }

    pub fn build<'py>(&self, py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
        match (value, &self.default) {
            (Value::Null, Some(default)) => Ok(default.bind(py).clone()),
            _ => self.builder.value(py, value),
        }
    }

    /// A value of the query, a header or a cookie: one value, a list, or the
    /// fields of a filter class.
    pub fn data<'py>(&self, py: Python<'py>, data: &Data) -> PyResult<Bound<'py, PyAny>> {
        match (data, &self.default) {
            (Data::Value(Value::Null), Some(default)) => {
                let default = default.bind(py);
                // A list of its own for each request: a handler may change it.
                match default.cast_exact::<PyList>() {
                    Ok(list) => Ok(list.get_slice(0, list.len()).into_any()),
                    Err(_) => Ok(default.clone()),
                }
            }
            (Data::Value(value), _) => self.builder.value(py, value),
            (Data::Object(_), _) => self.builder.checked_in(py, data, "query"),
            (Data::List(_), _) => self.builder.data(py, data),
        }
    }
}
