//! `@on_start` and `@on_stop` on a method of a unit.

use pyo3::prelude::*;

use super::marks::{HOOK, HookMark};
use super::tools::{Tools, own, type_name};
use crate::errors::stop;

const MAX_TIMEOUT: f64 = 600.0;

pub(crate) struct Hook {
    /// The number of the unit.
    pub unit: usize,
    pub method: String,
    /// `Orders.warm_up`
    pub name: String,
    pub starts: bool,
    pub timeout: f64,
}

/// The hooks of a unit, in the order they are written.
pub(crate) fn hooks_of<'py>(
    tools: &Tools<'py>,
    unit: usize,
    class: &Bound<'py, PyAny>,
) -> PyResult<Vec<Hook>> {
    let mut hooks = Vec::new();
    let names = class.getattr("__dict__")?.call_method0("copy")?;
    for name in names.try_iter()? {
        let method: String = name?.extract()?;
        let Some(member) = own(class, &method)? else {
            continue;
        };
        let Some(mark) = member.getattr_opt(HOOK)? else {
            continue;
        };
        let HookMark { when, timeout } = mark.extract()?;
        let name = format!("{}.{method}", type_name(class));
        if !tools.is_function(&member)? || !tools.is_coroutine(&member)? {
            stop!("{name}: a start or stop hook is an `async def` method");
        }
        if !(timeout > 0.0 && timeout <= MAX_TIMEOUT) {
            stop!("{name}: timeout is a number of seconds from 0 to {MAX_TIMEOUT}, not {timeout}");
        }
        hooks.push(Hook {
            unit,
            method,
            name,
            starts: when == "start",
            timeout,
        });
    }
    Ok(hooks)
}
