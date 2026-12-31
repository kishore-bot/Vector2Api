//! What the handlers and the providers ask of the graph.

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_inject::Graph;

use crate::errors::{from_core, stop};
use super::super::contract::is_contract;
use super::super::tools::{Tools, module_of, type_name};
use super::super::world::PyWorld;

// Import the optional package only when its class is already a handler hint.
pub(super) fn language_type(hint: &Bound<'_, PyAny>) -> PyResult<bool> {
    if !hint.is_instance_of::<PyType>() || module_of(hint) != "vector2.languages" {
        return Ok(false);
    }
    let language = hint.py().import("vector2.languages")?.getattr("Language")?;
    Ok(hint.is(&language))
}

pub(in crate::declare) type Wiring<'w, 't, 'py> = Graph<'w, PyWorld<'t, 'py>>;


/// Without this a client could send the value in the body.
pub(in crate::declare) fn refuse_provided<'py>(
    tools: &Tools<'py>,
    graph: &mut Wiring<'_, '_, 'py>,
    hint: &Bound<'py, PyAny>,
    name: &str,
    here: &str,
) -> PyResult<()> {
    let strip = |hint: Bound<'py, PyAny>| {
        let mut hint = tools.opened(&hint)?;
        while tools.is_origin(&hint, &tools.annotated)? {
            hint = tools.opened(&tools.args(&hint)?.remove(0))?;
        }
        PyResult::Ok(hint)
    };
    let mut wanted = strip(hint.clone())?;
    if super::super::cookie_session::is_cookie_session(tools, &wanted)? {
        stop!("{here}: CookieSession[...] stands only on a parameter of a @query, @command or @raw method");
    }
    let many = tools.is_list(&wanted)?;
    if many {
        wanted = strip(tools.args(&wanted)?.remove(0))?;
    }
    if !wanted.is_instance_of::<pyo3::types::PyType>() {
        return Ok(());
    }
    if is_contract(&wanted)? {
        let shown = type_name(hint);
        stop!("{here} is the contract {shown}. Write {name}: Inject[{shown}].");
    }
    let ty = graph.world().type_id(&wanted);
    let found = graph
        .provider_of(ty, many)
        .map(|found| found.map(String::from));
    if let Some(provider) = found.map_err(|error| raise(graph, error))? {
        let shown = type_name(hint);
        stop!("{here} is a {shown}, which {provider} provides. Write {name}: Inject[{shown}].");
    }
    Ok(())
}

/// The error of the graph, or the Python error that caused it.
pub(in crate::declare) fn raise(graph: &mut Wiring<'_, '_, '_>, error: v2_core::StartupError) -> PyErr {
    graph
        .world()
        .failed
        .take()
        .unwrap_or_else(|| from_core(error))
}
