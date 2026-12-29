//! The values of one run of a statement, read from the values of the call: for
//! one place of the lists, for a block of places, or for the whole op. A list is a
//! JSON array for the arrays a statement reads with JSON_TABLE.

use std::ops::Range;

use mysql_async::Value;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_sql::Arg;

use crate::json;
use crate::prepare::Step;
use crate::value;

/// Adds the values of one run of `step` to `out`. `place` is the place of the lists
/// that an item argument reads; `None` for a statement that runs once.
///
/// # Errors
/// A value is missing, has the wrong form, or does not fit its column.
pub fn push_one(
    step: &Step,
    values: &[Datum],
    keys: &[Datum],
    place: Option<usize>,
    added: bool,
    out: &mut Vec<Value>,
) -> Result<(), Fault> {
    for arg in &step.args {
        match arg {
            Arg::Slot(slot, bind) => {
                let datum = slot_of(values, *slot)?;
                if bind.list {
                    let mut text = Vec::new();
                    json::write_list(items_of(datum)?, bind.kind, &mut text)?;
                    out.push(Value::Bytes(text));
                } else {
                    out.push(value::scalar(datum, bind.kind)?);
                }
            }
            Arg::Item(slot, kind) => {
                let index = place.ok_or_else(|| Fault::Broken("an item is read outside a repeat".into()))?;
                let item = items_of(slot_of(values, *slot)?)?
                    .get(index)
                    .ok_or_else(|| Fault::Broken("a place is past the end of a list".into()))?;
                out.push(value::scalar(item, *kind)?);
            }
            Arg::Rows(lists) => {
                let mut text = Vec::new();
                text.push(b'[');
                rows_of(values, lists, &mut text)?;
                text.push(b']');
                out.push(Value::Bytes(text));
            }
            Arg::Added => out.push(Value::Int(i64::from(added))),
            Arg::Keys(kind) => {
                let mut text = Vec::new();
                json::write_list(keys, *kind, &mut text)?;
                out.push(Value::Bytes(text));
            }
        }
    }
    Ok(())
}

/// How many places a repeated statement runs over: the length of its lists. Every
/// list of the statement must have the same length.
///
/// # Errors
/// The statement has no list, or two of its lists differ in length.
pub fn places(step: &Step, values: &[Datum]) -> Result<usize, Fault> {
    let mut count = None;
    for arg in &step.args {
        if let Arg::Item(slot, _) = arg {
            let length = items_of(slot_of(values, *slot)?)?.len();
            match count {
                Some(seen) if seen != length => {
                    return Err(Fault::Broken("the lists of one statement differ in length".into()));
                }
                _ => count = Some(length),
            }
        }
    }
    count.ok_or_else(|| Fault::Broken("a repeated statement reads no list".into()))
}

/// Adds the keys that an insert wrote itself: the places of the list at `slot`
/// that ran now, or the one value of a single row.
///
/// # Errors
/// The slot is not in the call, or a place is past the end of the list.
pub fn written_keys(
    values: &[Datum],
    slot: u16,
    places: Option<Range<usize>>,
    keys: &mut Vec<Datum>,
) -> Result<(), Fault> {
    match (slot_of(values, slot)?, places) {
        (Datum::List(items), Some(range)) => keys.extend_from_slice(
            items.get(range).ok_or_else(|| Fault::Broken("a key place is past the list".into()))?,
        ),
        (Datum::List(items), None) => keys.extend_from_slice(items),
        (value, None) => keys.push(value.clone()),
        (_, Some(_)) => return Err(Fault::Broken("a list was expected in the call".into())),
    }
    Ok(())
}

/// Writes the rows of several list slots as JSON arrays, row after row, without the
/// outer brackets.
fn rows_of(values: &[Datum], lists: &[(u16, Kind)], out: &mut Vec<u8>) -> Result<(), Fault> {
    let Some((first, _)) = lists.first() else {
        return Ok(());
    };
    let count = items_of(slot_of(values, *first)?)?.len();
    let mut columns = Vec::with_capacity(lists.len());
    for (slot, kind) in lists {
        let items = items_of(slot_of(values, *slot)?)?;
        if items.len() != count {
            return Err(Fault::Broken("the lists of rows differ in length".into()));
        }
        columns.push((items, *kind));
    }
    for row in 0..count {
        if row > 0 {
            out.push(b',');
        }
        out.push(b'[');
        for (column, (items, kind)) in columns.iter().enumerate() {
            if column > 0 {
                out.push(b',');
            }
            json::write_item(&items[row], *kind, out)?;
        }
        out.push(b']');
    }
    Ok(())
}

fn slot_of(values: &[Datum], slot: u16) -> Result<&Datum, Fault> {
    values
        .get(usize::from(slot))
        .ok_or_else(|| Fault::Broken(format!("the call gives no value for place {slot}")))
}

fn items_of(datum: &Datum) -> Result<&[Datum], Fault> {
    match datum {
        Datum::List(items) => Ok(items),
        _ => Err(Fault::Broken("a list was expected in the call".into())),
    }
}
