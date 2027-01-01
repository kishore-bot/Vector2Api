//! The rules of one `Annotated`: which fit the type, and what they limit.

use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_schema::{TextRule, Type};
use super::super::tools::{Tools, type_name};
use crate::errors::stop;
use super::{MAX_TEXT, MAX_EMAIL, MAX_URL, MAX_TEXT_CHARS, MAX_BYTES};

/// Libraries whose objects in `Annotated` check a value there. Here they check
/// nothing, so they are refused: who wrote one believes that it holds. Any other
/// object stays what Python says it is, a note for somebody else.
const OTHERS: [&str; 6] = ["annotated_types", "pydantic", "pydantic_core", "msgspec", "fastapi", "typer"];

/// The rules of one `Annotated`. Each must fit the type it stands on.
pub(super) struct Rules<'t, 'py> {
    pub(super) tools: &'t Tools<'py>,
    pub(super) here: String,
    pub(super) classes: [(&'static str, Bound<'py, PyAny>); 6],
    pub(super) found: Vec<(&'static str, Bound<'py, PyAny>)>,
}

impl<'t, 'py> Rules<'t, 'py> {
    pub(super) fn new(tools: &'t Tools<'py>, here: &str) -> PyResult<Self> {
        let class = |name| tools.fields.getattr(name).map(|class| (name, class));
        Ok(Self {
            tools,
            here: here.into(),
            classes: [
                class("Range")?,
                class("MinLen")?,
                class("MaxLen")?,
                class("Pattern")?,
                class("Schemes")?,
                class("EmailRule")?,
            ],
            found: Vec::new(),
        })
    }

    pub(super) fn add(&mut self, extras: impl Iterator<Item = Bound<'py, PyAny>>) -> PyResult<()> {
        for extra in extras {
            let known = self.classes.iter().find_map(|(name, class)| match extra.is_instance(class) {
                Ok(true) => Some(Ok(*name)),
                Ok(false) => None,
                Err(error) => Some(Err(error)),
            });
            match known.transpose()? {
                Some(name) => self.found.push((name, extra)),
                None => self.refuse_silent(&extra)?,
            }
        }
        Ok(())
    }

    /// Stops for an object that looks like a check and would check nothing.
    fn refuse_silent(&self, extra: &Bound<'py, PyAny>) -> PyResult<()> {
        if let Some((name, _)) = self.classes.iter().find(|(_, class)| extra.is(class)) {
            stop!("{}: {name} without brackets checks nothing: write {name}(...)", self.here);
        }
        let class = match extra.cast::<PyType>() {
            Ok(class) => class.clone(),
            Err(_) => extra.get_type(),
        };
        let module = class.getattr("__module__")?.extract::<String>().unwrap_or_default();
        let library = module.split('.').next().unwrap_or_default();
        if OTHERS.contains(&library) {
            stop!(
                "{}: {} of {library} checks nothing here. Use the rules of vector2: Range, MinLen, MaxLen, Pattern",
                self.here,
                class.name()?
            );
        }
        Ok(())
    }

    pub(super) fn take(&mut self, wanted: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
        let count = self
            .found
            .iter()
            .filter(|(name, _)| *name == wanted)
            .count();
        if count > 1 {
            stop!("{} has more than one {wanted}", self.here);
        }
        let at = self.found.iter().position(|(name, _)| *name == wanted);
        Ok(at.map(|at| self.found.remove(at).1))
    }

    pub(super) fn range<T>(&mut self, lowest: T, highest: T) -> PyResult<(T, T)>
    where
        T: Copy + PartialOrd + std::fmt::Display + for<'a> FromPyObjectOwned<'a>,
    {
        let Some(rule) = self.take("Range")? else {
            return Ok((lowest, highest));
        };
        let side = |name: &str, usual: T| -> PyResult<T> {
            let value = rule.getattr(name)?;
            if value.is_none() {
                return Ok(usual);
            }
            match value.extract::<T>() {
                Ok(value) => Ok(value),
                Err(_) => stop!("{}: Range({name}={value}) does not fit its type", self.here),
            }
        };
        self.check(side("min", lowest)?, side("max", highest)?, lowest, highest)
    }

    pub(super) fn length(&mut self, longest: usize) -> PyResult<(usize, usize)> {
        let (low, high) = (self.take("MinLen")?, self.take("MaxLen")?);
        let read = |rule: Option<Bound<'py, PyAny>>, name| match rule {
            None => Ok(None),
            Some(rule) => match rule.getattr(name)?.extract::<usize>() {
                Ok(value) => Ok(Some(value)),
                Err(_) => stop!("{}: a length is a whole number, 0 or more", self.here),
            },
        };
        let low = read(low, "min")?.unwrap_or(0);
        // An explicit minimum may be above the usual limit.
        let high = read(high, "max")?.unwrap_or(longest.max(low));
        self.check(low, high, 0, usize::MAX)
    }

    pub(super) fn check<T>(&self, low: T, high: T, lowest: T, highest: T) -> PyResult<(T, T)>
    where
        T: PartialOrd + std::fmt::Display,
    {
        if !(lowest <= low && low <= high && high <= highest) {
            stop!("{}: no value can be between {low} and {high}", self.here);
        }
        Ok((low, high))
    }

    pub(super) fn byte_limit(&mut self) -> PyResult<usize> {
        let Some(rule) = self.take("MaxLen")? else {
            stop!("{}: bytes need a size limit, such as Annotated[bytes, MaxLen(65536)]", self.here);
        };
        match rule.getattr("max")?.extract::<usize>() {
            Ok(max) if (1..=MAX_BYTES).contains(&max) => Ok(max),
            _ => stop!("{}: MaxLen of bytes is from 1 to {MAX_BYTES}", self.here),
        }
    }

    pub(super) fn text(&mut self) -> PyResult<Type> {
        let email = self.take("EmailRule")?.is_some();
        let schemes: Option<Vec<String>> = match self.take("Schemes")? {
            Some(rule) => Some(rule.getattr("names")?.extract()?),
            None => None,
        };
        let pattern: Option<String> = match self.take("Pattern")? {
            Some(rule) => Some(rule.getattr("regex")?.extract()?),
            None => None,
        };
        let here = self.here.clone();
        if email && schemes.is_some() {
            stop!("{here}: a str is an e-mail address or a URL, not both");
        }
        if pattern.as_deref() == Some("") {
            stop!("{here}: Pattern needs a regular expression");
        }
        if schemes.as_ref().is_some_and(Vec::is_empty) {
            stop!("{here}: Schemes needs a scheme, such as Schemes(\"https\")");
        }
        let (format, longest) = match (email, &schemes) {
            (true, _) => ("email", MAX_EMAIL),
            (_, Some(_)) => ("url", MAX_URL),
            _ => ("", MAX_TEXT),
        };
        let (min_len, max_len) = self.length(longest)?;
        if max_len > MAX_TEXT_CHARS {
            stop!("{here}: MaxLen is at most {MAX_TEXT_CHARS} characters, which is 1 MiB of UTF-8");
        }
        let rule = TextRule::new(
            format,
            schemes.unwrap_or_default(),
            &pattern.unwrap_or_default(),
        );
        match rule {
            Ok(rule) => Ok(Type::Text {
                min_len,
                max_len,
                rule,
            }),
            Err(why) => stop!("{here}: {why}"),
        }
    }

    pub(super) fn refuse_unused(&self, hint: &Bound<'py, PyAny>) -> PyResult<()> {
        let _ = self.tools;
        match self.found.first() {
            Some((name, _)) => stop!(
                "{}: {name} does not apply to {}",
                self.here,
                type_name(hint)
            ),
            None => Ok(()),
        }
    }
}
