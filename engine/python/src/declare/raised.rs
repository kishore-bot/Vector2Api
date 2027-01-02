//! `errors=[...]`: the error classes that a route may raise. They are told to
//! OpenAPI and `explain`; nothing is checked when a request runs in release.

use pyo3::prelude::*;
use pyo3::types::PyType;

use crate::errors::stop;

pub(crate) struct Raised {
    pub class: Py<PyAny>,
    pub name: String,
    pub status: u16,
    pub code: String,
    /// The first line of the docstring.
    pub text: String,
}

pub(crate) fn read(given: &Bound<'_, PyAny>, place: &str) -> PyResult<Vec<Raised>> {
    let py = given.py();
    let base = py.import("vector2.errors")?.getattr("VectorError")?;
    let mut found = Vec::new();
    for class in given.try_iter()? {
        let class = class?;
        let Some(class) = class.cast::<PyType>().ok().filter(|one| one.is_subclass(&base).unwrap_or(false)) else {
            stop!("{place}: errors= lists classes of VectorError, such as NotFound, not {}", class.repr()?);
        };
        let name = class.name()?.to_string_lossy().into_owned();
        let status: u16 = class.getattr("status")?.extract()?;
        let code: String = class.getattr("code")?.extract()?;
        if !(400..600).contains(&status) {
            stop!("{place}: {name}.status is {status}. An error has a status from 400 to 599.");
        }
        let text = class.getattr("__doc__")?.extract::<Option<String>>()?.unwrap_or_default();
        let text = text.trim().lines().next().unwrap_or_default().trim().to_owned();
        found.push(Raised { class: class.clone().into_any().unbind(), name, status, code, text });
    }
    Ok(found)
}
