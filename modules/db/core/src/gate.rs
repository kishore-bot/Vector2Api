//! The `check` gates and the row expectations of a trip. Both run between trips,
//! so the first failure in written order is the one returned.

use std::cmp::Ordering;

use crate::datum::Datum;
use crate::decimal;
use crate::model::Kind;
use crate::driver::{Fault, Rows};
use crate::failure::Failure;
use crate::plan::Sign;
use crate::program::{Expect, Gate, Need};

/// True when the gate holds.
pub fn holds(gate: &Gate, slots: &[Datum]) -> Result<bool, Fault> {
    match gate {
        Gate::Compare { left, sign, right, kind } => {
            let a = slot(slots, left.0)?;
            let b = slot(slots, right.0)?;
            compare(a, b, *sign, *kind)
        }
        Gate::All(items) => {
            for item in items {
                if !holds(item, slots)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Gate::Any(items) => {
            for item in items {
                if holds(item, slots)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Gate::Not(inner) => Ok(!holds(inner, slots)?),
    }
}

fn slot(slots: &[Datum], index: u16) -> Result<&Datum, Fault> {
    slots
        .get(usize::from(index))
        .ok_or_else(|| Fault::Broken(format!("slot {index} is not filled")))
}

/// Compares two values. Nothing is less than or more than None: those signs are
/// false when a side is None.
pub fn compare(a: &Datum, b: &Datum, sign: Sign, kind: Option<Kind>) -> Result<bool, Fault> {
    match sign {
        Sign::Equal => equal(a, b, kind),
        Sign::NotEqual => equal(a, b, kind).map(|same| !same),
        _ => {
            if a.is_null() || b.is_null() {
                return Ok(false);
            }
            let ordering = order_of(a, b, kind)?;
            Ok(match sign {
                Sign::Less => ordering == Ordering::Less,
                Sign::LessEqual => ordering != Ordering::Greater,
                Sign::Greater => ordering == Ordering::Greater,
                Sign::GreaterEqual => ordering != Ordering::Less,
                Sign::Equal | Sign::NotEqual => false,
            })
        }
    }
}

fn equal(a: &Datum, b: &Datum, kind: Option<Kind>) -> Result<bool, Fault> {
    match (a, b) {
        (Datum::Null, Datum::Null) => Ok(true),
        (Datum::Null, _) | (_, Datum::Null) => Ok(false),
        _ => Ok(order_of(a, b, kind)? == Ordering::Equal),
    }
}

/// The order of two values by their kind: decimals exactly, UUIDs without case.
fn order_of(a: &Datum, b: &Datum, kind: Option<Kind>) -> Result<Ordering, Fault> {
    match (kind, a, b) {
        (Some(Kind::Decimal), _, _) => decimal::order(a, b),
        (Some(Kind::Uuid), Datum::Text(x), Datum::Text(y)) => {
            Ok(x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()))
        }
        _ => order(a, b),
    }
}

/// The order of two values of one kind. Mixed kinds are a broken call.
fn order(a: &Datum, b: &Datum) -> Result<Ordering, Fault> {
    Ok(match (a, b) {
        (Datum::Int(x), Datum::Int(y))
        | (Datum::Time(x), Datum::Time(y))
        | (Datum::Duration(x), Datum::Duration(y)) => x.cmp(y),
        (Datum::Bool(x), Datum::Bool(y)) => x.cmp(y),
        (Datum::Text(x), Datum::Text(y)) => x.cmp(y),
        (Datum::Bytes(x), Datum::Bytes(y)) => x.cmp(y),
        (Datum::Float(_) | Datum::Int(_), Datum::Float(_) | Datum::Int(_)) => {
            let x = as_float(a);
            let y = as_float(b);
            x.partial_cmp(&y)
                .ok_or_else(|| Fault::Form("a number is not a number (NaN)".into()))?
        }
        _ => return Err(Fault::Broken("values of two different kinds were compared".into())),
    })
}

#[allow(clippy::cast_precision_loss)]
fn as_float(value: &Datum) -> Option<f64> {
    match value {
        Datum::Int(number) => Some(*number as f64),
        Datum::Float(number) => Some(*number),
        _ => None,
    }
}

/// `None` when the expectation holds; the failure of the expectation otherwise.
pub fn expect<R: Rows>(expect: &Expect, results: &[Option<R>], slots: &[Datum]) -> Result<Option<Failure>, Fault> {
    let rows = results
        .get(expect.op)
        .and_then(Option::as_ref)
        .ok_or_else(|| Fault::Broken("an expectation reads a statement that gave nothing".into()))?;
    let holds = match expect.need {
        Need::Rows => !rows.is_empty(),
        Need::Changed => rows.count() > 0,
        Need::Positive { column } => {
            !rows.is_empty() && matches!(rows.get(0, usize::from(column))?, Datum::Int(number) if number > 0)
        }
        Need::Alike { unless: Some(op) } if results.get(op).and_then(Option::as_ref).is_some_and(|rows| rows.count() == 0) => true,
        Need::Alike { .. } => match (rows.is_empty(), rows.get(0, 0), rows.get(0, 1)) {
            (false, Ok(Datum::Int(all)), Ok(Datum::Int(held))) => all == held,
            _ => return Err(Fault::Broken("a statement did not give its two numbers".into())),
        },
        Need::AtMost(cap) => rows.len() <= cap,
        Need::AllOf(list) => match slot(slots, list.0)? {
            Datum::List(items) => rows.len() == items.len(),
            Datum::Null => rows.is_empty(),
            _ => return Err(Fault::Broken("the keys of a write are not a list".into())),
        },
    };
    Ok(if holds { None } else { Some(expect.fail.clone()) })
}
