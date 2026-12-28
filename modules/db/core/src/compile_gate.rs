//! A check of a plan becomes a gate between two trips.

use crate::compile::Build;
use crate::datum::Datum;
use crate::error::Res;
use crate::model::Kind;
use crate::plan::{Step, Test, Value};
use crate::program::Gate;
use crate::compile_step::model_of;

/// A check: its gate runs after the statements before it, and ends the trip.
pub(crate) fn check(b: &mut Build<'_>, step: &Step) -> Res<()> {
    let Step::Check { test, error } = step else {
        return Err(b.fail("internal: check expected"));
    };
    let gate = gate_of(b, test)?;
    b.open.gates.push((gate, error.clone()));
    b.close();
    Ok(())
}

fn gate_of(b: &mut Build<'_>, test: &Test) -> Res<Gate> {
    Ok(match test {
        Test::Compare { left, sign, right } => {
            let kind = compare_kind(b, left, right)?;
            let l = b.slot_of(left)?;
            let r = b.slot_of(right)?;
            Gate::Compare {
                left: l,
                sign: *sign,
                right: r,
                kind,
            }
        }
        Test::All(items) => Gate::All(gates_of(b, items)?),
        Test::Any(items) => Gate::Any(gates_of(b, items)?),
        Test::Not(inner) => Gate::Not(Box::new(gate_of(b, inner)?)),
    })
}

/// The kind of a value that a check compares, when the plan says it. An argument
/// has no kind here; it takes the kind of the other side.
fn value_kind(b: &Build<'_>, value: &Value) -> Res<Option<Kind>> {
    Ok(match value {
        Value::Row { step, field } => {
            let model = b
                .plan
                .steps
                .get(usize::from(step.0))
                .and_then(model_of)
                .ok_or_else(|| b.fail("internal: a row reads no model"))?;
            Some(b.field(model, *field)?.kind)
        }
        Value::Const(Datum::Int(_)) | Value::Counted(_) => Some(Kind::Int),
        Value::Const(Datum::Float(_)) => Some(Kind::Float),
        Value::Const(Datum::Bool(_)) | Value::Inserted(_) => Some(Kind::Bool),
        Value::Const(Datum::Time(_)) | Value::Now => Some(Kind::Time),
        Value::Const(Datum::Duration(_)) => Some(Kind::Duration),
        _ => None,
    })
}

/// The kind that two compared values are ordered by. Two kinds that cannot be
/// compared are refused when the plan loads, not when a request runs.
fn compare_kind(b: &Build<'_>, left: &Value, right: &Value) -> Res<Option<Kind>> {
    let l = value_kind(b, left)?;
    let r = value_kind(b, right)?;
    if l == Some(Kind::Json) || r == Some(Kind::Json) {
        return Err(b.fail("a JSON value cannot be compared; compare a field of another kind"));
    }
    Ok(match (l, r) {
        (None, other) | (other, None) => other,
        (Some(a), Some(c)) if a == c => Some(a),
        (Some(Kind::Decimal), Some(Kind::Int)) | (Some(Kind::Int), Some(Kind::Decimal)) => Some(Kind::Decimal),
        (Some(Kind::Int), Some(Kind::Float)) | (Some(Kind::Float), Some(Kind::Int)) => Some(Kind::Float),
        (Some(a), Some(c)) => {
            return Err(b.fail(format!(
                "a {} cannot be compared with a {}; compare values of one kind",
                crate::check_value::kind_name(a),
                crate::check_value::kind_name(c)
            )));
        }
    })
}

fn gates_of(b: &mut Build<'_>, items: &[Test]) -> Res<Vec<Gate>> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(gate_of(b, item)?);
    }
    Ok(out)
}
