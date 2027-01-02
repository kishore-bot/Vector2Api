//! `vector2 check`: a route of a feature whose answer is a table sends every
//! column of it, also one that is added later. The answer is a class of its own.

use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_inject::Provider;
use v2_studio_format::Level;

use super::units::Operation;
use crate::checking::{self, at, problem, with_fix};

/// `apart` is false in a monolith, where this is only told.
pub(crate) fn answers_tables<'a>(
    py: Python<'_>,
    units: &[(Provider, Bound<'_, PyAny>)],
    operations: impl Iterator<Item = &'a Operation>,
    apart: bool,
) -> PyResult<()> {
    let db = py.import("sys")?.getattr("modules")?.call_method1("get", ("vector2.db",))?;
    if db.is_none() {
        return Ok(());
    }
    let model = db.getattr("Model")?;
    let model = model.cast::<PyType>()?;
    let hints = py.import("typing")?.getattr("get_type_hints")?;
    for operation in operations {
        let Some((unit, class)) = units.get(operation.unit) else {
            continue;
        };
        if unit.feature.is_none() {
            continue;
        }
        let Some(function) = class.getattr_opt(operation.function.as_str())? else {
            continue;
        };
        // A hint that cannot be read is told where the route is compiled.
        let Ok(answer) = hints.call1((&function,)).and_then(|all| all.get_item("return")) else {
            continue;
        };
        let Some(table) = table_in(py, &answer, model, &mut HashSet::new())? else {
            continue;
        };
        let text = format!(
            "{} answers with the table {table}: every column of it is sent, also one that is added \
             later",
            operation.name
        );
        let fix = "Answer with a class of dto.py that has the fields that may leave the app";
        let mut one = with_fix(problem("border.table", text), fix.to_owned());
        one.level = if apart { Level::Warning } else { Level::Info };
        if let Some((file, line, column)) = checking::place(&function) {
            one = at(one, file, line, column);
        }
        checking::report(one);
    }
    Ok(())
}

/// The first table in a type: itself, inside `list[...]`, `X | None` or a page,
/// or a field of a dataclass.
fn table_in(
    py: Python<'_>,
    hint: &Bound<'_, PyAny>,
    model: &Bound<'_, PyType>,
    seen: &mut HashSet<usize>,
) -> PyResult<Option<String>> {
    if !seen.insert(hint.as_ptr() as usize) {
        return Ok(None);
    }
    if let Ok(class) = hint.cast::<PyType>()
        && class.is_subclass(model)?
    {
        return Ok(Some(class.name()?.to_string_lossy().into_owned()));
    }
    let typing = py.import("typing")?;
    for inner in typing.call_method1("get_args", (hint,))?.try_iter()? {
        if let Some(found) = table_in(py, &inner?, model, seen)? {
            return Ok(Some(found));
        }
    }
    let fields = py.import("dataclasses")?;
    if hint.cast::<PyType>().is_ok() && fields.call_method1("is_dataclass", (hint,))?.extract()? {
        let Ok(all) = typing.call_method1("get_type_hints", (hint,)) else {
            return Ok(None);
        };
        for value in all.call_method0("values")?.try_iter()? {
            if let Some(found) = table_in(py, &value?, model, seen)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}
