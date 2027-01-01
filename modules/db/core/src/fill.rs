//! Fills the slots of a run: from the arguments, the tenant, the time, and the rows
//! that earlier statements gave. Values are shared, not copied, where the
//! datum allows it (text and lists are reference counted).

use std::borrow::Cow;
use std::collections::HashSet;

use crate::check_value::{kind_fits, kind_name};
use crate::datum::Datum;
use crate::failure::Failure;
use crate::program::Check;
use crate::driver::{Fault, Rows};
use crate::op::Slot;
use crate::plan::{CallerPart, Math};
use crate::rules::Caller;
use crate::program::Source;
use crate::seal::Keys;
use crate::{new_key, search};

static NULL: Datum = Datum::Null;

/// What one run knows: the arguments, the tenant (Null when none) and the time.
pub struct Ctx<'a> {
    pub args: &'a [Datum],
    pub tenant: &'a Datum,
    pub now: i64,
    /// The keys of the encrypted fields of the entry.
    pub keys: Option<&'a Keys>,
    /// The caller of a call with rules of `only`.
    pub caller: Option<&'a Caller>,
}

impl<'a> Ctx<'a> {
    fn keys(&self) -> Result<&'a Keys, Fault> {
        self.keys.ok_or_else(|| Fault::Broken("an encrypted field needs encryption_key".into()))
    }
}

/// The keys of a text or, with `many`, of each text of a list.
fn sort_keys(value: Datum, many: bool) -> Result<Datum, Fault> {
    match value {
        Datum::List(values) if many => {
            let keys = values.iter().map(sort_key).collect::<Result<Vec<_>, _>>()?;
            Ok(Datum::List(keys.into()))
        }
        value => sort_key(&value),
    }
}

/// The key of a `Sorted()` text; of no text, no key.
pub(crate) fn sort_key(value: &Datum) -> Result<Datum, Fault> {
    match value {
        Datum::Null => Ok(Datum::Null),
        Datum::Text(text) => crate::sorted::key(text)
            .map(|key| Datum::Text(key.into()))
            .ok_or_else(|| Fault::Broken("the sort key of a text cannot be made".into())),
        _ => Err(Fault::Form("a Sorted() field takes a text".into())),
    }
}

/// The value at `path` inside `value`. A missing value stays None all the way.
pub fn walk_datum<'a>(value: &'a Datum, path: &[u16]) -> Result<&'a Datum, Fault> {
    let mut current = value;
    for index in path {
        match current {
            Datum::List(items) => {
                current = items
                    .get(usize::from(*index))
                    .ok_or_else(|| Fault::Form(format!("the value has no field {index}")))?;
            }
            Datum::Null => return Ok(&NULL),
            _ => return Err(Fault::Form("a value has a different form than the function expects".into())),
        }
    }
    Ok(current)
}

/// The argument `arg`, then the path inside it.
pub fn walk<'a>(args: &'a [Datum], arg: u16, path: &[u16]) -> Result<&'a Datum, Fault> {
    let value = args
        .get(usize::from(arg))
        .ok_or_else(|| Fault::Broken(format!("argument {arg} is missing")))?;
    walk_datum(value, path)
}

/// The value of one source.
pub fn eval<R: Rows>(
    src: &Source,
    ctx: &Ctx<'_>,
    slots: &[Datum],
    results: &[Option<R>],
) -> Result<Datum, Fault> {
    match src {
        Source::Const(datum) => Ok(datum.clone()),
        Source::Arg { arg, path } => Ok(walk(ctx.args, *arg, path)?.clone()),
        Source::Slot(slot) => slots
            .get(usize::from(slot.0))
            .cloned()
            .ok_or_else(|| Fault::Broken("a value reads a slot that is not filled".into())),
        Source::Seal { of, key, column, many } => {
            let value = eval(of, ctx, slots, results)?;
            let row = eval(key, ctx, slots, results)?;
            let keys = ctx.keys()?;
            if !*many {
                return keys.seal(column, ctx.tenant, &row, &value);
            }
            match (value, row) {
                (Datum::List(values), Datum::List(rows)) if values.len() == rows.len() => {
                    let sealed = values
                        .iter()
                        .zip(rows.iter())
                        .map(|(value, row)| keys.seal(column, ctx.tenant, row, value))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Datum::List(sealed.into()))
                }
                _ => Err(Fault::Broken("the lists of an add have different lengths".into())),
            }
        }
        Source::Open { of, key, column } => {
            let value = eval(of, ctx, slots, results)?;
            let row = eval(key, ctx, slots, results)?;
            ctx.keys()?.open(column, ctx.tenant, &row, &value)
        }
        Source::Blind { of, column, many } => {
            let value = eval(of, ctx, slots, results)?;
            let keys = ctx.keys()?;
            match value {
                Datum::List(values) if *many => {
                    let hashes = values
                        .iter()
                        .map(|value| keys.blind(column, ctx.tenant, value))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Datum::List(hashes.into()))
                }
                value => keys.blind(column, ctx.tenant, &value),
            }
        }
        Source::SortKey { of, many } => sort_keys(eval(of, ctx, slots, results)?, *many),
        Source::BlindAll { of, column } => {
            let value = eval(of, ctx, slots, results)?;
            Ok(Datum::List(ctx.keys()?.blind_all(column, ctx.tenant, &value)?.into()))
        }
        Source::Now => Ok(Datum::Time(ctx.now)),
        Source::Tenant => Ok(ctx.tenant.clone()),
        Source::Actor => Ok(ctx.caller.map_or(Datum::Null, |caller| caller.user.clone())),
        Source::Caller(part) => {
            // A program that reads the caller is only picked for a call that gave it.
            let caller = ctx.caller.ok_or_else(|| Fault::Broken("a rule reads a caller that the call did not give".into()))?;
            Ok(match part {
                CallerPart::User => caller.user.clone(),
                CallerPart::Tenant => ctx.tenant.clone(),
                CallerPart::Permissions => caller.permissions.clone(),
            })
        }
        Source::Prior { op, column, span } => {
            let rows = results
                .get(*op)
                .and_then(Option::as_ref)
                .ok_or_else(|| Fault::Broken("a value reads a statement that gave nothing".into()))?;
            if rows.is_empty() {
                return Err(Fault::Broken("a value reads a row that is not there".into()));
            }
            let value = rows.get(0, usize::from(*column))?;
            Ok(if *span { as_span(value) } else { value })
        }
        Source::Priors { op, column } => {
            let rows = results
                .get(*op)
                .and_then(Option::as_ref)
                .ok_or_else(|| Fault::Broken("a value reads a statement that gave nothing".into()))?;
            let found = (0..rows.len()).map(|row| rows.get(row, usize::from(*column))).collect::<Result<Vec<_>, _>>()?;
            Ok(Datum::List(found.into()))
        }
        Source::Math { op, left, right } => {
            let a = eval(left, ctx, slots, results)?;
            let b = eval(right, ctx, slots, results)?;
            math(*op, &a, &b)
        }
        Source::Items { of, path } => match eval(of, ctx, slots, results)? {
            Datum::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items.iter() {
                    out.push(walk_datum(item, path)?.clone());
                }
                Ok(Datum::List(out.into()))
            }
            Datum::Null => Ok(Datum::List(Vec::<Datum>::new().into())),
            _ => Err(Fault::Form("each= needs a list of items".into())),
        },
        Source::NoNulls { of } => Ok(match eval(of, ctx, slots, results)? {
            // Most lists have no None: they are shared, not copied.
            Datum::List(items) if items.iter().any(Datum::is_null) => {
                Datum::List(items.iter().filter(|item| !item.is_null()).cloned().collect::<Vec<_>>().into())
            }
            other => other,
        }),
        Source::Changed { op } => results
            .get(*op)
            .and_then(Option::as_ref)
            .and_then(|rows| i64::try_from(rows.count()).ok())
            .map(Datum::Int)
            .ok_or_else(|| Fault::Broken("a count reads a statement that gave nothing".into())),
        Source::Repeat { of, like } => {
            let value = eval(of, ctx, slots, results)?;
            let length = match slots.get(usize::from(like.0)) {
                Some(Datum::List(items)) => items.len(),
                Some(Datum::Null) | None => 0,
                Some(_) => return Err(Fault::Broken("a bulk write reads a value that is not a list".into())),
            };
            Ok(Datum::List(vec![value; length].into()))
        }
        Source::NewKey { given, like, .. } => new_key::fill(slots, *given, *like),
        Source::Document { of, shape, field, many } => {
            let value = eval(of, ctx, slots, results)?;
            if !*many {
                return shape.document(&value, field);
            }
            match value {
                Datum::Null => Ok(Datum::Null),
                Datum::List(items) => {
                    let documents = items
                        .iter()
                        .map(|item| shape.document(item, field))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(Datum::List(documents.into()))
                }
                _ => Err(Fault::Form(format!("field \"{field}\" needs a list of values here"))),
            }
        }
        Source::Cells { of, shape, field } => match eval(of, ctx, slots, results)? {
            Datum::Null => Ok(Datum::Null),
            Datum::Text(text) => shape.cells(&text, field),
            _ => Err(Fault::Broken(format!("the JSON field \"{field}\" did not come back as a text"))),
        },
    }
}

/// Fills the slots of one trip, in order.
pub fn fill<R: Rows>(
    fills: &[(Slot, Source)],
    ctx: &Ctx<'_>,
    slots: &mut [Datum],
    results: &[Option<R>],
) -> Result<(), Fault> {
    for (slot, src) in fills {
        let value = eval(src, ctx, slots, results)?;
        if let Some(target) = slots.get_mut(usize::from(slot.0)) {
            *target = value;
        }
    }
    Ok(())
}

fn math(op: Math, a: &Datum, b: &Datum) -> Result<Datum, Fault> {
    match (a, b) {
        (Datum::Null, _) | (_, Datum::Null) => Ok(Datum::Null),
        (Datum::Int(x), Datum::Int(y)) => {
            let result = match op {
                Math::Add => x.checked_add(*y),
                Math::Sub => x.checked_sub(*y),
                Math::Mul => x.checked_mul(*y),
            };
            result
                .map(Datum::Int)
                .ok_or_else(|| Fault::Form("a number is too big for an int".into()))
        }
        (Datum::Duration(x), Datum::Duration(y)) if op != Math::Mul => {
            let result = match op {
                Math::Add => x.checked_add(*y),
                _ => x.checked_sub(*y),
            };
            result.map(Datum::Duration).ok_or_else(too_long)
        }
        _ => {
            let (Some(x), Some(y)) = (as_float(a), as_float(b)) else {
                return Err(Fault::Form("arithmetic needs numbers".into()));
            };
            Ok(Datum::Float(match op {
                Math::Add => x + y,
                Math::Sub => x - y,
                Math::Mul => x * y,
            }))
        }
    }
}

/// A whole number of a duration column, as the duration it is.
pub(crate) fn as_span(value: Datum) -> Datum {
    match value {
        Datum::Int(micros) => Datum::Duration(micros),
        other => other,
    }
}

fn too_long() -> Fault {
    Fault::Form("a duration is too long".into())
}

#[allow(clippy::cast_precision_loss)]
fn as_float(value: &Datum) -> Option<f64> {
    match value {
        Datum::Int(number) => Some(*number as f64),
        Datum::Float(number) => Some(*number),
        _ => None,
    }
}

/// The checks of a trip, after its fills and before its statements. A value must
/// have the form of its field; a limit or a size must be a whole number in range.
///
/// # Errors
/// A value is of the wrong form (a fault), or a range is broken (a refusal).
pub fn check(checks: &[Check], slots: &[Datum]) -> Result<(), Failure> {
    for item in checks {
        match item {
            Check::Kind(slot, kind) => {
                let value = slots.get(usize::from(slot.0)).unwrap_or(&NULL);
                if !kind_fits(*kind, value) {
                    return Err(Failure::Fault(Fault::Form(format!(
                        "a value does not have the form of a {} field",
                        kind_name(*kind)
                    ))));
                }
            }
            Check::Unmixed(slot, kind) => {
                let value = slots.get(usize::from(slot.0)).unwrap_or(&NULL);
                let mixed = |value: &Datum| match kind {
                    crate::model::Kind::Duration => matches!(value, Datum::Int(_) | Datum::Float(_)),
                    _ => matches!(value, Datum::Duration(_)),
                };
                if mixed(value) || matches!(value, Datum::List(items) if items.iter().any(mixed)) {
                    return Err(Failure::Fault(Fault::Form(format!(
                        "a value does not have the form of a {} field",
                        kind_name(*kind)
                    ))));
                }
            }
            Check::Bytes(slot, max) => {
                let too_long = |value: &Datum| matches!(value, Datum::Bytes(raw) if raw.len() > *max as usize);
                let value = slots.get(usize::from(slot.0)).unwrap_or(&NULL);
                if too_long(value) || matches!(value, Datum::List(items) if items.iter().any(too_long)) {
                    return Err(Failure::refused("E_VALIDATION", &format!("a value is longer than the {max} bytes its field takes")));
                }
            }
            Check::Search(slot) => match slots.get(usize::from(slot.0)).unwrap_or(&NULL) {
                Datum::Null => {}
                Datum::Text(text) => {
                    if let Some(why) = search::refusal(text) {
                        return Err(Failure::refused("E_VALIDATION", &why));
                    }
                }
                _ => return Err(Failure::Fault(Fault::Form("a search needs a text".into()))),
            },
            Check::Keys { slot, max, uuid } => {
                keys(slots.get(usize::from(slot.0)).unwrap_or(&NULL), *max, *uuid)?;
            }
            Check::Range { slot, low, high, what } => {
                let value = slots.get(usize::from(slot.0)).unwrap_or(&NULL);
                match value {
                    Datum::Int(number) if (*low..=*high).contains(number) => {}
                    _ => {
                        return Err(Failure::refused(
                            "E_VALIDATION",
                            &format!("{what} must be a whole number from {low} to {high}"),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// The keys of `set_many`. A key twice would count as two rows and write one of
/// its two values, so it is refused before any statement runs.
fn keys(value: &Datum, max: usize, uuid: bool) -> Result<(), Failure> {
    let Datum::List(items) = value else {
        return match value {
            Datum::Null => Ok(()),
            _ => Err(Failure::Fault(Fault::Form("set_many needs a list of rows".into()))),
        };
    };
    if items.len() > max {
        return Err(Failure::refused("E_VALIDATION", &format!("set_many takes at most {max} rows; split the list")));
    }
    let mut seen = HashSet::with_capacity(items.len());
    for item in items.iter() {
        let key: Cow<'_, str> = match item {
            // One spelling: an encrypted value is bound to the text of its key.
            Datum::Text(text) if uuid && !hyphenated(text) => {
                return Err(Failure::refused(
                    "E_VALIDATION",
                    "set_many needs each id as a UUID with its hyphens, such as 01890a5d-ac96-774b-bcce-b302099a8057",
                ));
            }
            Datum::Text(text) if uuid => Cow::Owned(text.to_ascii_lowercase()),
            Datum::Text(text) => Cow::Borrowed(&**text),
            Datum::Int(number) => Cow::Owned(number.to_string()),
            _ => return Err(Failure::refused("E_VALIDATION", "every row of set_many needs its key")),
        };
        if !seen.insert(key) {
            return Err(Failure::refused("E_VALIDATION", "set_many got the same key twice; give each row once"));
        }
    }
    Ok(())
}

/// The 8-4-4-4-12 form, in small or capital letters.
fn hyphenated(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}
