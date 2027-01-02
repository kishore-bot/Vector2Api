//! The shape of a dataclass, its defaults and its type parameters.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};
use v2_schema::{Field, Type};
use super::super::build::Builder;
use super::super::tools::{Tools, type_name};
use crate::bridge::encode::Encoder;
use crate::errors::stop;
use super::Shape;

impl<'py> Tools<'py> {
    pub(super) fn object(
        &self,
        class: &Bound<'py, PyAny>,
        bound: &Bound<'py, PyDict>,
        here: &str,
        inside: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Shape> {
        let name = type_name(class);
        if inside.iter().any(|one| one.is(class)) {
            stop!("{here}: {name} contains itself, which is not supported yet");
        }
        let hints = self.hints(class, &name)?;
        let parameters = self.parameters(class)?;
        let mut fields = Vec::new();
        let mut builders: Vec<(Py<PyString>, Builder)> = Vec::new();
        // The names outside, in the order of the fields.
        let mut said: Vec<Box<str>> = Vec::new();
        inside.push(class.clone());
        for field in self
            .dataclasses
            .call_method1("fields", (class,))?
            .try_iter()?
        {
            let field = field?;
            if !field.getattr("init")?.is_truthy()? {
                continue;
            }
            let key: Bound<'py, PyString> = field.getattr("name")?.cast_into()?;
            let hint = hints.get_item(&key)?.expect("a field has a type");
            let hint = self.bound(&hint, bound)?;
            let place = format!("{name}.{}", key.to_string_lossy());
            if self.placed(&hint, &place)?.is_some() {
                stop!(
                    "{place}: Header(), Cookie() and Query() stand on a parameter of a handler, \
                     not on a field of a class"
                );
            }
            let (ty, builder) = self.shape_in(&hint, &place, inside)?.checked();
            let default = self.default_of(&field)?;
            let outside = self.outside(key.to_str()?, Some(&hint), &place)?;
            if fields.iter().any(|other: &Field| *other.name == *outside) {
                stop!("{here}: two fields of {name} are '{outside}' in JSON. Rename one of them.");
            }
            said.push(outside.as_str().into());
            fields.push(Field {
                name: outside.into(),
                ty,
                required: default.is_none(),
                // One that JSON cannot write stays out of a stored value.
                default: default
                    .and_then(|value| Encoder::default().encode(&value).ok())
                    .map(Vec::into_boxed_slice),
            });
            builders.push((key.unbind(), builder));
        }
        inside.pop();
        // The constructor must work with exactly these fields.
        let mut keys = Vec::with_capacity(builders.len());
        for (key, _) in &builders {
            keys.push(key.bind(self.py).to_str()?.to_owned());
        }
        for parameter in &parameters {
            if parameter.default.is_none() && !parameter.collects() && !keys.contains(&parameter.name) {
                stop!(
                    "{here}: {name} cannot be built, because '{}' is not a field",
                    parameter.name
                );
            }
        }
        for key in &keys {
            if !parameters.iter().any(|parameter| parameter.name == *key) {
                stop!("{here}: {name}(...) does not take '{key}'");
            }
        }
        let checks = class.hasattr("__post_init__")?;
        let builder = Builder::Object(class.clone().unbind(), builders, checks, said.into());
        Ok(Shape::of(Type::Object(fields), builder))
    }

    pub(super) fn default_of(&self, field: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let value = field.getattr("default")?;
        if !value.is(&self.missing) {
            return Ok(Some(value));
        }
        let factory = field.getattr("default_factory")?;
        match factory.is(&self.missing) {
            true => Ok(None),
            false => factory.call0().map(Some),
        }
    }

    /// The hint with the type parameters of its class filled in.
    pub(super) fn bound(
        &self,
        hint: &Bound<'py, PyAny>,
        bound: &Bound<'py, PyDict>,
    ) -> PyResult<Bound<'py, PyAny>> {
        if bound.is_empty() {
            return Ok(hint.clone());
        }
        if let Ok(Some(value)) = bound.get_item(hint) {
            return Ok(value);
        }
        let Ok(names) = hint.getattr("__parameters__") else {
            return Ok(hint.clone());
        };
        let mut values = Vec::new();
        for name in names.try_iter()? {
            let name = name?;
            values.push(bound.get_item(&name)?.unwrap_or(name));
        }
        match values.is_empty() {
            true => Ok(hint.clone()),
            false => hint.get_item(pyo3::types::PyTuple::new(self.py, values)?),
        }
    }
}
