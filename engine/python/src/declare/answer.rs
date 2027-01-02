//! The rule for what a route returns: a type with named fields, never a plain
//! `dict`. Checked once, when the application is made.

use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PyDict, PyEllipsis, PyFrozenSet, PyMemoryView, PyNone, PySet, PyString, PyType};

use super::tools::{Tools, module_of, type_name};
use crate::errors::stop;
use crate::flows::{Flow, Sender};
use crate::values::is_class;

const USE_A_CLASS: &str = "Return a dataclass, so the fields have names and types";

impl<'py> Tools<'py> {
    pub fn check_answer(&self, hints: &Bound<'py, PyDict>, place: &str) -> PyResult<()> {
        match hints.get_item("return")? {
            Some(hint) => self.answer(&hint, place, &mut Vec::new()),
            None => {
                stop!("{place} needs a return type, such as -> Order, or -> None. {USE_A_CLASS}.")
            }
        }
    }

    /// Like [`Tools::check_answer`] for an `@on_error` method, which may also
    /// name the error that it returns.
    pub fn check_caught_answer(&self, hints: &Bound<'py, PyDict>, place: &str) -> PyResult<()> {
        // What stands in `seen` is allowed where it is named.
        let errors = self.py.get_type::<pyo3::exceptions::PyBaseException>().into_any();
        match hints.get_item("return")? {
            Some(hint) => self.answer(&hint, place, &mut vec![errors]),
            None => self.check_answer(hints, place),
        }
    }

    /// The type of an `@event`, whose fields go to clients as an answer does.
    pub fn check_value(&self, hint: &Bound<'py, PyAny>, place: &str) -> PyResult<()> {
        self.answer(hint, place, &mut Vec::new())
    }

    fn answer(
        &self,
        hint: &Bound<'py, PyAny>,
        here: &str,
        seen: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<()> {
        if let Some(value) = self.aliased(hint)? {
            return self.answer(&value, here, seen);
        }
        if hint.is_none() || is_class::<PyNone>(hint) {
            return Ok(());
        }
        let origin = self.origin(hint)?;
        let inner = self.args(hint)?;
        if let Some(origin) = &origin {
            if origin.is(&self.literal) {
                return Ok(());
            }
            if origin.is(&self.annotated) {
                return self.answer(&inner[0], here, seen);
            }
            if let Some(value) = self.aliased(origin)? {
                let arguments = pyo3::types::PyTuple::new(self.py, inner)?;
                return self.answer(&value.get_item(arguments)?, here, seen);
            }
            if origin.is(&self.union) {
                return inner
                    .iter()
                    .try_for_each(|member| self.answer(member, here, seen));
            }
        }
        let base = origin.as_ref().unwrap_or(hint);
        if base.is(self.py.get_type::<Flow>()) || base.is(self.py.get_type::<Sender>()) {
            stop!(
                "{here} has a {}. Only a @stream returns a Flow, as its whole answer, and a Send \
                 never travels.",
                type_name(base)
            );
        }
        if base.is(&self.any) || is_class::<PyAny>(base) {
            stop!(
                "{here} returns {}, which can be anything. {USE_A_CLASS}.",
                type_name(hint)
            );
        }
        let Ok(class) = base.cast::<PyType>() else {
            // `sentinel()` of Python 3.15, and that of typing_extensions.
            if matches!(&*base.get_type().name()?.to_cow()?, "sentinel" | "Sentinel") {
                stop!("{here} has the sentinel {}. An answer cannot hold it: use None.", base.repr()?);
            }
            return Ok(());
        };
        let is = |name: &str| class.is_subclass(&self.abc.getattr(name)?);
        if is("Mapping")? || self.is_typeddict.call1((base,))?.is_truthy()? {
            stop!("{here} returns {}. {USE_A_CLASS}.", type_name(hint));
        }
        let streams = is("AsyncIterable")?;
        let text = is_class::<PyString>(base)
            || is_class::<PyBytes>(base)
            || is_class::<PyByteArray>(base)
            || is_class::<PyMemoryView>(base);
        let built_in = ["builtins", "collections", "collections.abc"].contains(&&*module_of(base));
        if inner.is_empty() && !text && built_in && (streams || is("Collection")?) {
            stop!(
                "{here} returns {}. Say what is in it, such as list[Order].",
                type_name(hint)
            );
        }
        if (is_class::<PySet>(base) || is_class::<PyFrozenSet>(base))
            && inner.first().is_some_and(|item| self.is_dataclass(item).unwrap_or(false))
        {
            stop!("{here} returns {}. A set holds single values; return a list of classes.", type_name(hint));
        }
        let allowed = || seen.iter().any(|one| one.cast::<PyType>().is_ok_and(|one| class.is_subclass(one).unwrap_or(false)));
        if !built_in && !self.is_dataclass(base)? && !self.is_written(class)? && !allowed() {
            stop!("{here} returns {}, which is no dataclass. {USE_A_CLASS}.", type_name(hint));
        }
        // An async generator also names what it is sent, which no client sees.
        let shown = if streams { 1 } else { inner.len() };
        for member in inner.iter().take(shown) {
            if !member.is_instance_of::<PyEllipsis>() {
                self.answer(member, here, seen)?;
            }
        }
        if self.is_dataclass(base)? && !seen.iter().any(|one| one.is(base)) {
            seen.push(base.clone());
            let name = type_name(base);
            for (field, hint) in self.hints(base, here)? {
                self.answer(&hint, &format!("{here}: {name}.{field}"), seen)?;
            }
        }
        Ok(())
    }

    /// A class of the standard kinds, or one that comes from them.
    fn is_written(&self, class: &Bound<'py, PyType>) -> PyResult<bool> {
        let builtins = self.py.import("builtins")?;
        for name in ["str", "int", "float", "bytes", "bytearray", "memoryview", "list", "tuple", "set", "frozenset"] {
            if class.is_subclass(&builtins.getattr(name)?)? {
                return Ok(true);
            }
        }
        for known in [&self.date, &self.time, &self.timedelta, &self.uuid, &self.decimal, &self.enum_class] {
            if class.is_subclass(known)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
