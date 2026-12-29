//! Reads one mark `(module, options)`, of `__vector_work__` or `__vector_door__`: the module's name, and
//! the fields of its options dataclass as cells.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};
use v2_loader::Owned;

use super::tools::{Tools, type_name};
use crate::errors::stop;

/// How deep a list option may nest.
const DEPTH: usize = 4;

/// The module of a mark and the plain fields of its options.
pub(super) fn read_mark<'py>(
    tools: &Tools<'py>,
    mark: &Bound<'py, PyAny>,
    place: &str,
    // The attribute that was read, for the message.
    name: &str,
) -> PyResult<(String, Vec<(String, Owned)>)> {
    let wrong = || format!("{place}: the mark {name} is (module name, options dataclass)");
    let Ok(mark) = mark.cast::<PyTuple>() else {
        stop!("{}", wrong());
    };
    if mark.len() != 2 {
        stop!("{}", wrong());
    }
    let Ok(module) = mark.get_item(0)?.extract::<String>() else {
        stop!("{}", wrong());
    };
    let options = mark.get_item(1)?;
    if options.is_instance_of::<PyType>() || !tools.is_dataclass(&options)? {
        stop!("{}", wrong());
    }
    let fields = tools.dataclasses.call_method1("fields", (&options,))?;
    let mut found = Vec::new();
    for field in fields.try_iter()? {
        let name: String = field?.getattr("name")?.extract()?;
        let value = option(tools, &options.getattr(&*name)?, &name, place, 0)?;
        found.push((name, value));
    }
    Ok((module, found))
}

/// An option as a module reads it.
fn option<'py>(
    tools: &Tools<'py>,
    value: &Bound<'py, PyAny>,
    name: &str,
    place: &str,
    depth: usize,
) -> PyResult<Owned> {
    if value.is_none() {
        return Ok(Owned::Null);
    }
    if value.is_instance(&tools.enum_class)? {
        return option(tools, &value.getattr("value")?, name, place, depth);
    }
    // `bool` is also an `int`, so it comes first.
    Ok(if value.is_instance_of::<PyBool>() {
        Owned::Bool(value.is_truthy()?)
    } else if value.is_instance_of::<PyInt>() {
        Owned::Int(value.extract()?)
    } else if value.is_instance_of::<PyFloat>() {
        Owned::Float(value.extract()?)
    } else if value.is_instance_of::<PyString>() {
        Owned::Text(value.extract()?)
    } else if let Ok(bytes) = value.cast::<PyBytes>() {
        Owned::Bytes(bytes.as_bytes().to_vec().into())
    } else if depth < DEPTH
        && (value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>())
    {
        let items = value.try_iter()?;
        let items = items.map(|item| option(tools, &item?, name, place, depth + 1));
        Owned::List(items.collect::<PyResult<_>>()?)
    } else {
        stop!(
            "{}: the option {name} is a {}. Use None, a bool, int, float, str, bytes or a \
             list of these.",
            place,
            type_name(value.get_type().as_any())
        )
    })
}
