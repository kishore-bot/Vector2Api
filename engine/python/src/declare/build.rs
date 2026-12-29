//! Makes Python objects from checked values.

use std::sync::Arc;

use pyo3::IntoPyObjectExt;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyFrozenSet, PyList, PySet, PyString, PyTuple};
use v2_schema::{Data, Value, data_kind};

use crate::bridge::kinds::delta_of_text;
use crate::values::Secret;

pub(crate) enum Builder {
    /// The value itself.
    Plain,
    Secret,
    /// Called with the checked text, such as `date.fromisoformat`.
    FromText(Py<PyAny>),
    /// A `timedelta` of the checked duration.
    Duration,
    /// `set[X]`, or `frozenset[X]`.
    Set(Box<Builder>, bool),
    /// From the JSON value to the enum member.
    Choice(Py<PyDict>),
    List(Box<Builder>),
    /// `tuple[X, ...]`, and `tuple[X, X]`: a list that becomes a tuple.
    Many(Box<Builder>),
    /// `tuple[X, Y]`: one for each place.
    Tuple(Vec<Builder>),
    /// A class and its fields in order. Called with the fields that were sent,
    /// so the class applies its own defaults.
    /// The flag: the class has a `__post_init__`, which may refuse the values.
    /// The last: the name of each field outside, for the place of a problem.
    Object(Py<PyAny>, Vec<(Py<PyString>, Builder)>, bool, Arc<[Box<str>]>),
    /// One for each member of a union, with the JSON kind it reads.
    Union(Vec<(&'static str, Builder)>),
}

impl Builder {
    pub fn value<'py>(&self, py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
        let plain = match value {
            Value::Null => return Ok(py.None().into_bound(py)),
            Value::Bool(flag) => flag.into_bound_py_any(py)?,
            Value::Int(n) => n.into_bound_py_any(py)?,
            Value::Float(x) => x.into_bound_py_any(py)?,
            Value::Text(text) => PyString::new(py, text).into_any(),
        };
        match (self, value) {
            (Self::Plain, _) => Ok(plain),
            (Self::Secret, Value::Text(text)) => {
                Ok(Bound::new(py, Secret::new(text.to_string()))?.into_any())
            }
            (Self::FromText(build), _) => build.bind(py).call1((plain,)),
            (Self::Duration, Value::Text(text)) => delta_of_text(py, text),
            (Self::Choice(members), _) => members.bind(py).get_item(plain)?.ok_or_else(mismatch),
            (Self::Union(members), _) => {
                let kind = match value {
                    Value::Bool(_) => "bool",
                    Value::Text(_) => "text",
                    _ => "number",
                };
                member(members, kind)?.value(py, value)
            }
            _ => Err(mismatch()),
        }
    }

    pub fn data<'py>(&self, py: Python<'py>, data: &Data) -> PyResult<Bound<'py, PyAny>> {
        match (data, self) {
            (Data::Value(Value::Null), _) => Ok(py.None().into_bound(py)),
            (_, Self::Union(members)) => member(members, data_kind(data))?.data(py, data),
            (Data::Value(value), _) => self.value(py, value),
            (Data::List(items), Self::List(build)) => {
                let items = items.iter().map(|item| build.data(py, item));
                Ok(PyList::new(py, items.collect::<PyResult<Vec<_>>>()?)?.into_any())
            }
            (Data::List(items), Self::Set(build, frozen)) => {
                let items = items.iter().map(|item| build.data(py, item)).collect::<PyResult<Vec<_>>>()?;
                Ok(match frozen {
                    true => PyFrozenSet::new(py, items)?.into_any(),
                    false => PySet::new(py, items)?.into_any(),
                })
            }
            (Data::List(items), Self::Many(build)) => {
                let items = items.iter().map(|item| build.data(py, item));
                Ok(PyTuple::new(py, items.collect::<PyResult<Vec<_>>>()?)?.into_any())
            }
            (Data::List(items), Self::Tuple(places)) => {
                let items = items.iter().zip(places).map(|(item, build)| build.data(py, item));
                Ok(PyTuple::new(py, items.collect::<PyResult<Vec<_>>>()?)?.into_any())
            }
            (Data::Object(values), Self::Object(class, fields, ..)) => {
                let arguments = PyDict::new(py);
                for (value, (name, build)) in values.iter().zip(fields) {
                    if let Some(value) = value {
                        arguments.set_item(name, build.data(py, value)?)?;
                    }
                }
                class.bind(py).call((), Some(&arguments))
            }
            _ => Err(mismatch()),
        }
    }
}

/// The builder of the union member that reads this JSON kind.
pub(super) fn member<'a>(members: &'a [(&'static str, Builder)], kind: &str) -> PyResult<&'a Builder> {
    let found = members.iter().find(|(member, _)| *member == kind);
    found.map(|(_, build)| build).ok_or_else(mismatch)
}

/// The check and the builder come from one type hint, so this is a bug.
fn mismatch() -> PyErr {
    PyRuntimeError::new_err("a checked value does not fit its builder")
}
