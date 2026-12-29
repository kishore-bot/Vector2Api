//! `@raw`: a route that gets the request as it came and writes the body itself.
//! What it takes and gives is checked here, once, at the start.

use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};

use super::out::{Classes, Out};
use super::tools::Tools;
use crate::errors::stop;
use crate::values::is_class;

/// Whether the hint of a parameter is `vector2.Request`.
pub(super) fn is_request(hint: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(hint.is(hint.py().get_type::<crate::host::RawIn>().as_any()))
}

/// The return type of a `@raw` route is `Reply[bytes]`. It leaves `hints`, so
/// nothing later takes it for JSON.
pub(super) fn answer<'py>(tools: &Tools<'py>, hints: &Bound<'py, PyDict>, place: &str) -> PyResult<Out> {
    let classes = Classes::read(tools.py)?;
    let mut found = false;
    if let Some(mut hint) = hints.get_item("return")? {
        while let Some(real) = tools.aliased(&hint)? {
            hint = real;
        }
        if tools.origin(&hint)?.is_some_and(|origin| origin.is(classes.reply.bind(tools.py))) {
            found = is_class::<PyBytes>(&tools.args(&hint)?.remove(0));
        }
    }
    if !found {
        stop!("{place}: a @raw route returns the answer as it is: -> Reply[bytes].");
    }
    hints.set_item("return", tools.py.None())?;
    Ok(Out { raw: true, ..Out::none(classes) })
}
