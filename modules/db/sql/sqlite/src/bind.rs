//! Values on their way into SQLite, in the stored form of each column: a time is
//! text, a decimal is canonical text, a bool is 0 or 1. A list goes in as one JSON
//! array text, which `json_each` reads back, so the values stay bound.

use rusqlite::types::Value;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_schema::Value as Json;
use v2_schema::json::{write_str, write_value};

use crate::decimal;
use crate::time;

/// One value in the stored form of its kind. SQLite takes any value in any column,
/// so a value that does not suit the kind is refused here, as PostgreSQL does.
///
/// # Errors
/// The value does not suit the kind, or a time or decimal is not valid.
pub fn stored(datum: &Datum, kind: Kind) -> Result<Value, Fault> {
    Ok(match (kind, datum) {
        (_, Datum::Null) => Value::Null,
        // As PostgreSQL: the same value must be stored or refused on both.
        (_, Datum::Text(text)) if text.contains('\0') => {
            return Err(Fault::Form("a text with a zero byte cannot be stored".into()));
        }
        (Kind::Bool, Datum::Bool(flag)) => Value::Integer(i64::from(*flag)),
        (Kind::Int, Datum::Int(number)) => Value::Integer(*number),
        (Kind::Duration, Datum::Duration(number)) => Value::Integer(*number),
        // The one spelling, so that the texts sort as the times do.
        (Kind::TimeOfDay, Datum::Text(text)) => Value::Text(
            v2_schema::time_of_day(text)
                .map(v2_schema::time_text)
                .ok_or_else(|| Fault::Form(v2_schema::NOT_A_TIME.into()))?,
        ),
        // Exact up to 2^53; above that a float would round.
        (Kind::Float, Datum::Int(number)) if number.unsigned_abs() <= 1 << 53 => Value::Real(*number as f64),
        // SQLite would store NaN as NULL.
        (Kind::Float, Datum::Float(number)) if !number.is_nan() => Value::Real(*number),
        (Kind::Decimal, Datum::Int(number)) => Value::Text(number.to_string()),
        (Kind::Decimal, Datum::Float(number)) if number.is_finite() => {
            Value::Text(decimal::stored(&number.to_string())?)
        }
        (Kind::Decimal, Datum::Text(text)) => Value::Text(decimal::stored(text)?),
        (Kind::Text | Kind::Uuid | Kind::Date | Kind::Json, Datum::Text(text)) => Value::Text(text.to_string()),
        (Kind::Time, Datum::Time(micros)) => Value::Text(time::text(*micros)?),
        (Kind::Bytes, Datum::Bytes(raw)) => Value::Blob(raw.to_vec()),
        (_, Datum::List(_)) => return Err(Fault::Broken("a list is bound as a JSON array, not as one value".into())),
        _ => return Err(Fault::Form(format!("the value does not suit a column of kind {kind:?}"))),
    })
}

/// A key or value as the array of a list: its JSON form, in the stored form.
pub fn write_item(out: &mut Vec<u8>, item: &Value) {
    match item {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Integer(number) => write_value(out, &Json::Int(*number)),
        Value::Real(number) => write_value(out, &Json::Float(*number)),
        Value::Text(text) => write_str(out, text),
        // Read back with `unhex` by the statement (see the dialect).
        Value::Blob(raw) => write_str(out, &v2_db::json::hex(raw)),
    }
}

/// A JSON array of stored values, as the text that `json_each` reads.
#[must_use]
pub fn array<'a>(items: impl Iterator<Item = &'a Value>) -> Value {
    let mut out = vec![b'['];
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_item(&mut out, item);
    }
    out.push(b']');
    // Only ASCII and escaped text go in, so the bytes are UTF-8.
    Value::Text(String::from_utf8(out).unwrap_or_else(|_| "[]".into()))
}

/// Rows of JSON arrays, one per place in `places`, each with one item of every list.
///
/// # Errors
/// A place is outside a list, or a value does not suit its kind.
pub fn rows(lists: &[(&[Datum], Kind)], places: std::ops::Range<usize>) -> Result<Value, Fault> {
    let mut out = vec![b'['];
    for (index, place) in places.enumerate() {
        if index > 0 {
            out.push(b',');
        }
        out.push(b'[');
        for (column, (items, kind)) in lists.iter().enumerate() {
            if column > 0 {
                out.push(b',');
            }
            let item = items
                .get(place)
                .ok_or_else(|| Fault::Broken(format!("place {place} is outside a list")))?;
            write_item(&mut out, &stored(item, *kind)?);
        }
        out.push(b']');
    }
    out.push(b']');
    Ok(Value::Text(String::from_utf8(out).unwrap_or_else(|_| "[]".into())))
}

/// A whole list as the JSON array of its stored items.
///
/// # Errors
/// An item does not suit the kind.
pub fn list(items: &[Datum], kind: Kind) -> Result<Value, Fault> {
    let stored: Vec<Value> = items.iter().map(|item| stored(item, kind)).collect::<Result<_, _>>()?;
    Ok(array(stored.iter()))
}

/// A value of a key without a kind: a number or a text, as the value is.
///
/// # Errors
/// The value cannot be a key.
pub fn key_of(datum: &Datum) -> Result<Value, Fault> {
    match datum {
        Datum::Int(number) | Datum::Duration(number) => Ok(Value::Integer(*number)),
        Datum::Bool(flag) => Ok(Value::Integer(i64::from(*flag))),
        Datum::Text(text) => Ok(Value::Text(text.to_string())),
        Datum::Time(micros) => Ok(Value::Text(time::text(*micros)?)),
        _ => Err(Fault::Broken("a key must be a number or text".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_a_json_array_of_stored_items() {
        let items = [Datum::Text("1.50".into()), Datum::Int(2), Datum::Float(0.5)];
        let value = list(&items, Kind::Decimal).unwrap();
        assert_eq!(value, Value::Text("[\"1.5\",\"2\",\"0.5\"]".into()));
        let value = list(&[Datum::Text("a\"b".into())], Kind::Text).unwrap();
        assert_eq!(value, Value::Text("[\"a\\\"b\"]".into()));
    }

    #[test]
    fn a_value_of_another_kind_is_refused() {
        for (value, kind) in [
            (Datum::Text("5".into()), Kind::Int),
            (Datum::Int(5), Kind::Text),
            (Datum::Int(1), Kind::Bool),
            (Datum::Int((1 << 53) + 1), Kind::Float),
            (Datum::Float(f64::NAN), Kind::Float),
            // PostgreSQL stores no zero byte either.
            (Datum::Text("a\0b".into()), Kind::Text),
            (Datum::Text("\0".into()), Kind::Json),
        ] {
            assert!(stored(&value, kind).is_err(), "{value:?} as {kind:?}");
        }
    }

    #[test]
    fn a_time_is_bound_as_its_stored_text() {
        let value = stored(&Datum::Time(0), Kind::Time).unwrap();
        assert_eq!(value, Value::Text("1970-01-01T00:00:00.000000Z".into()));
    }

    #[test]
    fn rows_of_two_lists_are_pairs_per_place() {
        let ids = [Datum::Int(7), Datum::Int(8)];
        let names = [Datum::Text("x".into()), Datum::Null];
        let value = rows(&[(&ids, Kind::Int), (&names, Kind::Text)], 0..2).unwrap();
        assert_eq!(value, Value::Text("[[7,\"x\"],[8,null]]".into()));
    }
}

#[cfg(test)]
mod bytes_tests {
    use super::*;

    #[test]
    fn bytes_are_a_blob_alone_and_hex_in_a_json_array() {
        let value = stored(&Datum::Bytes(vec![0, 255].into()), Kind::Bytes).unwrap();
        assert_eq!(value, Value::Blob(vec![0, 255]));
        assert_eq!(array([value].iter()), Value::Text("[\"00ff\"]".into()));
        assert!(stored(&Datum::Bytes(vec![0].into()), Kind::Text).is_err());
    }
}
