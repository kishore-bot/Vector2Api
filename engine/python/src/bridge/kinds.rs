//! `timedelta` and `set` between Python and their JSON.

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyDelta, PyList};
use v2_schema::{duration_text, parse_duration};

const DAY: i64 = 86_400_000_000;

/// The `timedelta` of this many microseconds. Every `i64` of them fits one.
pub(crate) fn delta(py: Python<'_>, micros: i64) -> PyResult<Bound<'_, PyAny>> {
    let rest = micros.rem_euclid(DAY);
    // Both parts are far inside an `i32`.
    let days = micros.div_euclid(DAY) as i32;
    let made = PyDelta::new(py, days, (rest / 1_000_000) as i32, (rest % 1_000_000) as i32, false)?;
    Ok(made.into_any())
}

/// The `timedelta` of a checked duration text.
pub(crate) fn delta_of_text<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyAny>> {
    delta(py, parse_duration(text).map_err(PyValueError::new_err)?)
}

/// The microseconds of a `timedelta`.
pub(crate) fn delta_micros(value: &Bound<'_, PyAny>) -> PyResult<i64> {
    let py = value.py();
    let part = |name| value.getattr(name)?.extract::<i64>();
    let days = part(intern!(py, "days"))?;
    let below = part(intern!(py, "seconds"))? * 1_000_000 + part(intern!(py, "microseconds"))?;
    let all = i128::from(days) * i128::from(DAY) + i128::from(below);
    i64::try_from(all)
        .map_err(|_| PyValueError::new_err("a timedelta here is at most 106751991 days, in either direction"))
}

/// A `timedelta` in its JSON spelling, such as `PT1H30M`.
#[pyfunction]
pub(crate) fn delta_text(value: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(duration_text(delta_micros(value)?))
}

/// The `timedelta` of its JSON spelling.
#[pyfunction]
pub(crate) fn delta_of_json<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyAny>> {
    delta_of_text(py, text)
}

/// The items of a set as a list, in the order of every other writer.
#[pyfunction]
pub(crate) fn set_items<'py>(value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
    in_order(value)
}

/// The items of a set in their order, so that an answer and its `ETag` are the
/// same every time. An enum is ordered by its value.
pub(crate) fn in_order<'py>(value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
    let py = value.py();
    let items = PyList::new(py, value.try_iter()?.collect::<PyResult<Vec<_>>>()?)?;
    let sorted = items.sort().or_else(|_| {
        let operator = py.import("operator")?;
        let key = operator.call_method1("attrgetter", ("value",))?;
        let kwargs = pyo3::types::PyDict::new(py);
        kwargs.set_item(intern!(py, "key"), key)?;
        items.call_method(intern!(py, "sort"), (), Some(&kwargs)).map(drop)
    });
    sorted.map_err(|_| PyTypeError::new_err("a set in an answer needs values that have an order, such as str or int"))?;
    Ok(items)
}
