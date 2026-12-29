//! `set[T]` and `frozenset[T]`, and the limits of a `timedelta`.

use pyo3::prelude::*;
use v2_schema::Type;

use super::super::build::Builder;
use super::super::tools::{Tools, type_name};
use super::rules::Rules;
use super::{MAX_ITEMS, Shape};
use crate::bridge::kinds::delta_micros;
use crate::errors::stop;

impl<'py> Tools<'py> {
    pub(super) fn set(
        &self,
        hint: &Bound<'py, PyAny>,
        frozen: bool,
        here: &str,
        rules: &mut Rules<'_, 'py>,
        inside: &mut Vec<Bound<'py, PyAny>>,
    ) -> PyResult<Shape> {
        let (min_len, max_len) = rules.length(MAX_ITEMS)?;
        let written = self.args(hint)?.remove(0);
        let shape = self.shape_in(&written, &format!("{here}, in the set"), inside)?;
        // What may stand in a query: one value that is equal to another or not.
        let single = matches!(
            shape.ty,
            Type::Bool
                | Type::Int { .. }
                | Type::Float { .. }
                | Type::Text { .. }
                | Type::Choice(_)
                | Type::Date
                | Type::DateTime
                | Type::Time
                | Type::Duration { .. }
                | Type::Uuid
                | Type::Decimal
        );
        if !single || shape.nullable || matches!(shape.builder, Builder::Secret) {
            stop!(
                "{here}: a set holds single values, such as str, int, UUID, date or an Enum, \
                 not {}. Use a list.",
                type_name(&written)
            );
        }
        let ty = Type::List { item: Box::new(shape.ty), min_len, max_len, unique: true };
        Ok(Shape::of(ty, Builder::Set(Box::new(shape.builder), frozen)))
    }

    pub(super) fn duration(&self, rules: &mut Rules<'_, 'py>, here: &str) -> PyResult<Shape> {
        let (mut min, mut max) = (i64::MIN, i64::MAX);
        if let Some(rule) = rules.take("Range")? {
            for (name, limit) in [("min", &mut min), ("max", &mut max)] {
                let value = rule.getattr(name)?;
                if value.is_none() {
                    continue;
                }
                if !value.is_instance(&self.timedelta)? {
                    stop!("{here}: Range of a timedelta takes timedelta values, such as Range(min=timedelta(0))");
                }
                *limit = delta_micros(&value)?;
            }
            if min > max {
                stop!("{here}: no value can be between the limits of its Range");
            }
        }
        Ok(Shape::of(Type::Duration { min, max }, Builder::Duration))
    }
}
