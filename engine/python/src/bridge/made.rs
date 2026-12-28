//! A module's answer made into objects by a description that was worked out once.
//! The description is plain data (kinds, classes, field names), so the engine knows
//! nothing of the module that gave it.
//!
//! `None`: the value as it is. `("call", f)`: `f(value)`. `("time", epoch, unit)`: a
//! list whose second item counts units. `("list", part)`: one part for each item.
//! `("set", kind, part)`: `kind` of one part for each item.
//! `("each", parts)`: a list of a fixed length. `("object", cls, names, parts)`: a
//! list of fields, given to `cls` by name. `("nothing",)`: always None. A NULL stays
//! None, except for `("each", ...)`, which needs its list.

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyFloat, PyInt, PyList, PyString, PyTuple};
use v2_abi::{Answer, Cell, Value};

use super::answers::untyped;
use super::cells::Args;
use super::invoke;

enum Part {
    Plain,
    Nothing,
    Time { epoch: Py<PyAny>, unit: Py<PyAny> },
    Call(Py<PyAny>),
    List(Box<Part>),
    Each(Vec<Part>),
    /// `set` or `frozenset`, and one part for each item.
    Set(Py<PyAny>, Box<Part>),
    Object { class: Py<PyAny>, names: Py<PyTuple>, parts: Vec<Part> },
}

/// `tuple(map(other, values))`, without a call of `other` for a value that goes to
/// a module as it is: None, and exactly `str`, `bool`, `float`, `bytes` or an
/// `int` of 64 bits. A subclass, such as an enum, is for `other`.
#[pyfunction]
pub(crate) fn handed<'py>(values: &Bound<'py, PyList>, other: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyTuple>> {
    let handed = values.iter().map(|value| {
        let kept = value.is_none()
            || value.is_exact_instance_of::<PyString>()
            || value.is_exact_instance_of::<PyBool>()
            || value.is_exact_instance_of::<PyFloat>()
            || value.is_exact_instance_of::<PyBytes>()
            || value.is_exact_instance_of::<PyInt>() && value.extract::<i64>().is_ok();
        if kept { Ok(value) } else { other.call1((value,)) }
    });
    PyTuple::new(values.py(), handed.collect::<PyResult<Vec<_>>>()?)
}

/// A description, read into Rust.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Maker(Part);

/// The answer of a module that waits for [`Maker::make`], so that the objects are
/// made by the task that asked, straight from the cells.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Held(pub(crate) Answer);

#[pymethods]
impl Maker {
    #[new]
    fn new(description: Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(Self(read(&description)?))
    }

    /// The object, from a [`Held`] answer or from the same values as Python.
    fn make<'py>(&self, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let py = value.py();
        if let Ok(held) = value.cast::<Held>() {
            return make(py, &self.0, held.get().0.cell());
        }
        let args = PyTuple::new(py, [value])?;
        args_cell(&Args::read(&args)?, |cell| make(py, &self.0, cell))?
    }
}

fn args_cell<R>(args: &Args<'_>, read: impl FnOnce(Value<'_>) -> R) -> PyResult<R> {
    args.with_cell(|cell: &Cell<'_>| match cell.get() {
        Value::List([only]) => Ok(read(only.get())),
        _ => Err(PyTypeError::new_err("one value was expected")),
    })?
}

fn read(description: &Bound<'_, PyAny>) -> PyResult<Part> {
    if description.is_none() {
        return Ok(Part::Plain);
    }
    let items = description.cast::<PyTuple>()?;
    let kind: String = items.get_item(0)?.extract()?;
    let at = |place: usize| items.get_item(place);
    let parts = |from: Bound<'_, PyAny>| from.try_iter()?.map(|one| read(&one?)).collect::<PyResult<Vec<_>>>();
    Ok(match kind.as_str() {
        "nothing" => Part::Nothing,
        "time" => Part::Time { epoch: at(1)?.unbind(), unit: at(2)?.unbind() },
        "call" => Part::Call(at(1)?.unbind()),
        "list" => Part::List(Box::new(read(&at(1)?)?)),
        "each" => Part::Each(parts(at(1)?)?),
        "set" => Part::Set(at(1)?.unbind(), Box::new(read(&at(2)?)?)),
        "object" => {
            let names = at(2)?.cast_into::<PyTuple>()?;
            let parts = parts(at(3)?)?;
            if names.len() != parts.len() {
                return Err(PyValueError::new_err("an object needs one part for each name"));
            }
            Part::Object { class: at(1)?.unbind(), names: names.unbind(), parts }
        }
        _ => return Err(PyValueError::new_err(format!("{kind} is no kind of a part"))),
    })
}

/// The items of a list that must have `length` of them.
fn fields(value: Value<'_>, length: usize) -> PyResult<&[Cell<'_>]> {
    match value {
        Value::List(items) if items.len() == length => Ok(items),
        Value::List(items) => Err(PyValueError::new_err(format!(
            "the module answered {} values where {length} were expected",
            items.len()
        ))),
        _ => Err(PyTypeError::new_err("the module answered a value that is not a list")),
    }
}

fn make<'py>(py: Python<'py>, part: &Part, value: Value<'_>) -> PyResult<Bound<'py, PyAny>> {
    let null = matches!(value, Value::Null);
    Ok(match part {
        Part::Plain => untyped(py, value)?,
        Part::Nothing => py.None().into_bound(py),
        Part::Time { .. } | Part::Call(_) | Part::List(_) | Part::Set(..) | Part::Object { .. } if null => py.None().into_bound(py),
        Part::Time { epoch, unit } => {
            let Value::List([_, count]) = value else {
                return Err(PyTypeError::new_err("the module answered a value that is not a time"));
            };
            epoch.bind(py).add(unit.bind(py).mul(untyped(py, count.get())?)?)?
        }
        Part::Call(function) => function.bind(py).call1((untyped(py, value)?,))?,
        Part::List(inner) => {
            let Value::List(items) = value else {
                return Err(PyTypeError::new_err("the module answered a value that is not a list"));
            };
            let made = items.iter().map(|item| make(py, inner, item.get())).collect::<PyResult<Vec<_>>>()?;
            PyList::new(py, made)?.into_any()
        }
        Part::Set(class, inner) => {
            let Value::List(items) = value else {
                return Err(PyTypeError::new_err("the module answered a value that is not a list"));
            };
            let made = items.iter().map(|item| make(py, inner, item.get())).collect::<PyResult<Vec<_>>>()?;
            class.bind(py).call1((PyList::new(py, made)?,))?
        }
        Part::Each(parts) => {
            let items = fields(value, parts.len())?;
            let made = parts.iter().zip(items).map(|(part, item)| make(py, part, item.get()));
            PyList::new(py, made.collect::<PyResult<Vec<_>>>()?)?.into_any()
        }
        Part::Object { class, names, parts } => {
            let items = fields(value, parts.len())?;
            let made = parts.iter().zip(items).map(|(part, item)| make(py, part, item.get()));
            let made = made.collect::<PyResult<Vec<_>>>()?;
            invoke::call(class.bind(py), &made, Some(names.bind(py)))?
        }
    })
}
