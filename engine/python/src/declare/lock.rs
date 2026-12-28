//! `lock=` of `@command` and `@unit`: of all commands with one lock name and one
//! tenant, one runs at a time. The database module takes and holds it.

use pyo3::prelude::*;
use pyo3::types::{PyEllipsis, PyString};

use crate::errors::stop;

/// The most bytes of a name.
const MOST: usize = 64;

/// The lock of one route. `route` is what its mark says: nothing (`...`, then the
/// unit decides), `None` (no lock) or a name. `command`: a write that is not a
/// stream or a session.
pub(crate) fn of(
    route: &Bound<'_, PyAny>,
    unit: Option<&Bound<'_, PyAny>>,
    command: bool,
    place: &str,
) -> PyResult<Option<Py<PyString>>> {
    let said = if route.is(PyEllipsis::get(route.py())) {
        // The lock of a unit is for its commands: its queries only read.
        unit.filter(|_| command)
    } else {
        Some(route).filter(|value| !value.is_none())
    };
    let Some(said) = said else {
        return Ok(None);
    };
    if !command {
        stop!("{place}: lock= goes with a @command, which writes in one transaction. Remove lock=.");
    }
    let Ok(name) = said.cast::<PyString>() else {
        stop!("{place}: lock= is a fixed text, such as lock=\"tasks\", and the same for every request");
    };
    let text = name.to_str()?;
    if text.is_empty() || text.len() > MOST {
        stop!("{place}: the name of lock= has 1 to {MOST} bytes");
    }
    if text.contains(['{', '}']) {
        stop!("{place}: the name of lock= is a fixed text: a value in braces is not put in. The tenant is added by itself.");
    }
    Ok(Some(name.clone().unbind()))
}
