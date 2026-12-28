//! A value that an earlier step read from a row, and the sums that a duration or
//! a time of day may stand in.

use crate::compile::Build;
use crate::compile_step::model_of;
use crate::datum::Datum;
use crate::error::Res;
use crate::model::{Field, FieldId, Kind};
use crate::plan::{Math, Value};
use crate::program::Source;
use crate::seal::Column;

impl Build<'_> {
    /// The field `field` of the row that step `step` gave.
    pub(crate) fn row_source(&mut self, step: u16, field: FieldId) -> Res<Source> {
        let produced = self.produced_of(step)?;
        let column = crate::program::column_of(&produced.cols, field).ok_or_else(|| {
            self.fail(format!("step {step} does not give field {}; the check should have added it", field.0))
        })?;
        let Some(model) = self.plan.steps.get(usize::from(step)).and_then(model_of) else {
            return Ok(Source::Prior { op: produced.op, column, span: false });
        };
        let found = self.field(model, field)?;
        let (shape, name, sealed) = (found.shape.clone(), found.name.clone(), found.encrypted);
        let prior = Source::Prior { op: produced.op, column, span: found.kind == Kind::Duration };
        // A JSON field comes back as its document: read it into values.
        if let Some(shape) = shape {
            return Ok(Source::Cells { of: Box::new(prior), shape, field: name });
        }
        if !sealed {
            return Ok(prior);
        }
        let owner = self.model(model)?;
        let key = crate::program::column_of(&produced.cols, owner.key)
            .ok_or_else(|| self.fail("internal: a sealed value needs the key of its row"))?;
        Ok(Source::Open {
            of: Box::new(prior),
            key: Box::new(Source::Prior { op: produced.op, column: key, span: false }),
            column: Column::of(owner, field),
        })
    }
}

/// Why this value cannot be written to `target`: a plain number that stands for
/// a duration would be microseconds. `source` is the field of a column value.
pub(crate) fn math_fault(target: &Field, source: Option<&Field>, value: &Value) -> Option<String> {
    if let Some(source) = source
        && (source.kind == Kind::Duration) != (target.kind == Kind::Duration)
    {
        return Some(format!(
            "field \"{}\" cannot take the value of \"{}\": only a duration goes into a duration",
            target.name, source.name
        ));
    }
    let Value::Math { op, left, right } = value else {
        return None;
    };
    let number = |one: &Value| matches!(one, Value::Const(Datum::Int(_) | Datum::Float(_)));
    let wrong = match target.kind {
        Kind::TimeOfDay => true,
        Kind::Duration => *op == Math::Mul || number(left) || number(right),
        _ => false,
    };
    wrong.then(|| {
        format!(
            "field \"{}\" is a {}; add or subtract a timedelta to a duration, and give a time of day a whole new value",
            target.name,
            crate::check_value::kind_name(target.kind)
        )
    })
}
