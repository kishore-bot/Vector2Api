//! `guards=` and `around=`: which classes stand before and around a handler.
//! The order is fixed here: the app first, then the feature, then the unit, each
//! list as written. A class that is named twice runs once.

use pyo3::prelude::*;
use pyo3::types::{PyList, PyTuple, PyType};

use super::marks::{PROVIDER, ROLE, UNIT};
use super::tools::{Tools, own, type_name};
use crate::errors::stop;

/// Marks the class of a guard, and of an around.
pub(crate) const GUARD: (&str, &str) = ("__vector_guard__", "allow");
pub(crate) const AROUND: (&str, &str) = ("__vector_around__", "around");

/// The classes for one handler.
#[derive(Default, Clone)]
pub(crate) struct Chain<'py> {
    pub guards: Vec<Bound<'py, PyAny>>,
    pub arounds: Vec<Bound<'py, PyAny>>,
}

impl<'py> Chain<'py> {
    pub fn is_empty(&self) -> bool {
        self.guards.is_empty() && self.arounds.is_empty()
    }

    /// Reads and checks `guards=` and `around=` of one place.
    pub fn read(
        tools: &Tools<'py>,
        place: &str,
        guards: Option<&Bound<'py, PyAny>>,
        arounds: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Self> {
        Ok(Self {
            guards: listed(tools, place, "guards", GUARD, guards)?,
            arounds: listed(tools, place, "around", AROUND, arounds)?,
        })
    }

    /// `inner` after this one.
    pub fn then(&self, inner: &Self) -> Self {
        let join = |outer: &[Bound<'py, PyAny>], inner: &[Bound<'py, PyAny>]| {
            let mut all: Vec<Bound<'py, PyAny>> = Vec::new();
            for class in outer.iter().chain(inner) {
                if !all.iter().any(|one| one.is(class)) {
                    all.push(class.clone());
                }
            }
            all
        };
        Self {
            guards: join(&self.guards, &inner.guards),
            arounds: join(&self.arounds, &inner.arounds),
        }
    }
}

fn listed<'py>(
    tools: &Tools<'py>,
    place: &str,
    word: &str,
    (mark, method): (&str, &str),
    classes: Option<&Bound<'py, PyAny>>,
) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let Some(classes) = classes else {
        return Ok(Vec::new());
    };
    if !classes.is_instance_of::<PyTuple>() && !classes.is_instance_of::<PyList>() {
        stop!("{place}: {word} takes a tuple of classes, such as {word}=(Name,)");
    }
    let decorator = if method == "allow" { "@guard" } else { "@around" };
    let mut found = Vec::new();
    for class in classes.try_iter()? {
        let class = class?;
        if !class.is_instance_of::<PyType>() || own(&class, mark)?.is_none() {
            stop!(
                "{place}: {word} lists {}, which is not a class marked {decorator}",
                type_name(&class)
            );
        }
        check(tools, &class, decorator, method)?;
        found.push(class);
    }
    Ok(found)
}

/// The method is there, is of the right kind, and takes the call.
fn check<'py>(
    tools: &Tools<'py>,
    class: &Bound<'py, PyAny>,
    decorator: &str,
    method: &str,
) -> PyResult<()> {
    let name = type_name(class);
    if own(class, UNIT)?.is_some() || own(class, PROVIDER)?.is_some() || own(class, ROLE)?.is_some()
    {
        stop!("{name} is marked {decorator}, so give it no other mark");
    }
    let shape = match method {
        "allow" => "async def allow(self, call: Call) -> bool",
        _ => "async def around(self, call: Call) with one yield",
    };
    let Some(function) = class.getattr_opt(method)? else {
        stop!("{name} is marked {decorator}, so write `{shape}` in it");
    };
    let fits = match method {
        "allow" => tools.is_function(&function)? && !tools.is_generator(&function)?,
        _ => tools.is_async_generator(&function)?,
    };
    if !fits || tools.parameters(&function)?.len() != 2 {
        stop!("{name}.{method}: write it as `{shape}`");
    }
    Ok(())
}
