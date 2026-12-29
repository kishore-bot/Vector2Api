//! `StartupError`: the application is wired wrongly.

use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;

create_exception!(
    vector2,
    StartupError,
    PyException,
    "The application is wired wrongly. Raised before it serves anything."
);

pub(crate) fn from_core(error: v2_core::StartupError) -> PyErr {
    StartupError::new_err(error.to_string())
}

/// An error of Python as the text of a mistake at startup.
pub(crate) fn to_core(py: Python<'_>, error: &PyErr) -> v2_core::StartupError {
    let text = error.value(py).to_string();
    if error.is_instance_of::<StartupError>(py) {
        return v2_core::StartupError::new(text);
    }
    let name = error.get_type(py).qualname();
    let name = name.map_or_else(|_| "error".into(), |name| name.to_string());
    v2_core::StartupError::new(format!("{name}: {text}"))
}

/// Leaves with a `StartupError`.
macro_rules! stop {
    ($($message:tt)+) => {
        return Err($crate::errors::StartupError::new_err(format!($($message)+)))
    };
}
pub(crate) use stop;
