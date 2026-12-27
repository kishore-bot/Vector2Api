//! Finds the marked methods of a class that a provider gives.

use std::collections::HashSet;

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_inject::{Kind, Provider};

use super::marks::{DOOR, ON_ERROR, OPERATION, UNIT, WORK};
use super::tools::own;
use super::units::Wiring;
use crate::errors::stop;

/// The class whose methods the value of a provider has.
pub(super) fn class_of<'py>(graph: &mut Wiring<'_, '_, 'py>, provider: &Provider) -> Option<Bound<'py, PyAny>> {
    let world = graph.world();
    let source = || world.sources[provider.source as usize].object.clone();
    match provider.kind {
        Kind::Unit | Kind::Class => Some(source()),
        Kind::Function => Some(world.types[provider.gives as usize].clone()),
        Kind::Object => Some(source().get_type().into_any()),
        Kind::Settings | Kind::Caller | Kind::List | Kind::Module | Kind::Contract => None,
    }
}

/// One marked method of a class.
pub(super) struct Marked<'py> {
    pub name: String,
    pub member: Bound<'py, PyAny>,
    pub mark: Bound<'py, PyAny>,
    /// The mark is `@on_error`, not work of a module.
    pub fault: bool,
}

/// Each marked method, as the class and its bases write them. No property runs.
pub(super) fn marked<'py>(class: &Bound<'py, PyAny>) -> PyResult<Vec<Marked<'py>>> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for one in class.cast::<PyType>()?.mro() {
        for item in one.getattr("__dict__")?.call_method0("items")?.try_iter()? {
            let (name, member): (String, Bound<'py, PyAny>) = item?.extract()?;
            // The first class that writes the name wins, marked or not.
            if !seen.insert(name.clone()) || name.starts_with("__") {
                continue;
            }
            // `@staticmethod` and `@classmethod` keep the mark inside.
            let inner = member.getattr_opt("__func__")?;
            // Only a route of a unit has a step of a module around it. A mark
            // anywhere else would be silently without effect, such as no payment.
            let plain = inner.as_ref().unwrap_or(&member);
            if plain.getattr_opt(DOOR)?.is_some()
                && (plain.getattr_opt(OPERATION)?.is_none() || own(class, UNIT)?.is_none())
            {
                stop!(
                    "{}.{name} is marked for a step around a route, but it is no route of a unit. \
                     Add @query or @command in a @unit, or remove the mark.",
                    class.getattr("__name__")?
                );
            }
            let read = |mark: &str| -> PyResult<Option<Bound<'py, PyAny>>> {
                let found = match member.getattr_opt(mark)? {
                    Some(found) => Some(found),
                    None => match &inner {
                        Some(inner) => inner.getattr_opt(mark)?,
                        None => None,
                    },
                };
                Ok(found.filter(|found| !found.is_none()))
            };
            match (read(WORK)?, read(ON_ERROR)?) {
                (Some(_), Some(_)) => stop!(
                    "{}.{name} is work of a module and @on_error at once. Make two methods.",
                    class.getattr("__name__")?
                ),
                (Some(mark), None) => found.push(Marked { name, member, mark, fault: false }),
                (None, Some(mark)) => found.push(Marked { name, member, mark, fault: true }),
                (None, None) => {}
            }
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}
