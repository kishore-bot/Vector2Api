//! One value on its way to Neo4j, written the way 1.0.0 stored it. The form is
//! chosen by how the value is used (`Enc`): a plain value, a sort key of a decimal,
//! its words, or a search query.

use neo4rs::{BoltBoolean, BoltBytes, BoltFloat, BoltInteger, BoltList, BoltNull, BoltString, BoltType};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;

use crate::value::decimal;
use crate::value::time;

/// How a value is written into a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enc {
    /// The stored form of a value of this kind.
    Value(Kind),
    /// A list of values of this kind, for `IN`.
    List(Kind),
    /// The sort key of a decimal, for comparisons and ordering.
    Sort,
    /// The sort keys of a list of decimals.
    SortList,
    /// The words of a searchable text, as the stored hidden property has them.
    Words,
    /// The words of a text as a search query: each one must be found.
    Query,
}

/// A query that finds nothing: a search without one word matches no row, and an
/// empty text is an error for the index.
const NOTHING: &str = "vector2 AND NOT vector2";

/// The parameter of one value.
///
/// # Errors
/// The value does not have the form of its kind.
pub fn encode(enc: Enc, datum: &Datum) -> Result<BoltType, Fault> {
    match enc {
        Enc::Value(kind) => value(kind, datum),
        Enc::List(kind) => list(datum, |item| value(kind, item)),
        Enc::Sort => sort(datum),
        Enc::SortList => list(datum, sort),
        Enc::Words => match datum {
            Datum::Null => Ok(null()),
            Datum::Text(text) => Ok(string(&words(text).join(" "))),
            _ => Err(form("a searchable field takes text")),
        },
        Enc::Query => match datum {
            Datum::Null => Ok(string(NOTHING)),
            Datum::Text(text) => {
                // Only letters and digits, lower case, so no word is an operator of the index.
                let found = words(text);
                Ok(string(&if found.is_empty() { NOTHING.to_owned() } else { found.join(" AND ") }))
            }
            _ => Err(form("a search takes text")),
        },
    }
}

/// Words as 1.0.0 `words_of`: letters and digits, lower case, no underscore.
#[must_use]
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

#[must_use]
pub fn null() -> BoltType {
    BoltType::Null(BoltNull)
}

#[must_use]
pub fn string(text: &str) -> BoltType {
    BoltType::String(BoltString::from(text))
}

#[must_use]
pub fn integer(number: i64) -> BoltType {
    BoltType::Integer(BoltInteger::new(number))
}

#[must_use]
pub fn strings(items: &[String]) -> BoltType {
    BoltType::List(BoltList::from(items.iter().map(|item| string(item)).collect::<Vec<_>>()))
}

fn value(kind: Kind, datum: &Datum) -> Result<BoltType, Fault> {
    Ok(match (kind, datum) {
        (_, Datum::Null) => null(),
        (Kind::Bool, Datum::Bool(flag)) => BoltType::Boolean(BoltBoolean::new(*flag)),
        (Kind::Int, Datum::Int(number)) => integer(*number),
        (Kind::Duration, Datum::Duration(number)) => integer(*number),
        (Kind::TimeOfDay, Datum::Text(text)) => {
            let micros = v2_schema::time_of_day(text).ok_or_else(|| form(v2_schema::NOT_A_TIME))?;
            string(&v2_schema::time_text(micros))
        }
        (Kind::Float, Datum::Float(number)) if number.is_finite() => BoltType::Float(BoltFloat::new(*number)),
        (Kind::Float, Datum::Int(number)) => BoltType::Float(BoltFloat::new(*number as f64)),
        (Kind::Float, Datum::Float(_)) => return Err(form("NaN and infinity cannot be stored")),
        (Kind::Text | Kind::Date, Datum::Text(text)) => string(text),
        (Kind::Uuid, Datum::Text(text)) => string(&text.to_ascii_lowercase()),
        (Kind::Decimal, Datum::Text(text)) => string(&decimal::canonical(text).map_err(Fault::Form)?),
        (Kind::Decimal, Datum::Int(number)) => string(&number.to_string()),
        (Kind::Decimal, Datum::Float(number)) => string(&decimal::canonical(&number.to_string()).map_err(Fault::Form)?),
        (Kind::Time, Datum::Time(micros)) => string(&time::text(*micros).map_err(Fault::Form)?),
        // JSON is stored as text, and the core gives it as the text of the document.
        (Kind::Json, Datum::Text(text)) => string(text),
        (Kind::Json, _) => return Err(Fault::Broken("a JSON value must come as the text of its document".into())),
        (Kind::Bytes, Datum::Bytes(raw)) => BoltType::Bytes(BoltBytes::new(bytes::Bytes::copy_from_slice(raw))),
        _ => return Err(Fault::Form(format!("a value does not have the kind {kind:?}"))),
    })
}

fn sort(datum: &Datum) -> Result<BoltType, Fault> {
    Ok(match datum {
        Datum::Null => null(),
        Datum::Text(text) => string(&decimal::sort_key(text).map_err(Fault::Form)?),
        Datum::Int(number) => string(&decimal::sort_key(&number.to_string()).map_err(Fault::Form)?),
        // As MongoDB: the shortest text of the float.
        Datum::Float(number) => {
            let text = decimal::canonical(&number.to_string()).map_err(Fault::Form)?;
            string(&decimal::sort_key(&text).map_err(Fault::Form)?)
        }
        _ => return Err(form("a decimal takes text or a number")),
    })
}

fn list(datum: &Datum, each: impl Fn(&Datum) -> Result<BoltType, Fault>) -> Result<BoltType, Fault> {
    match datum {
        Datum::Null => Ok(null()),
        Datum::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                out.push(each(item)?);
            }
            Ok(BoltType::List(BoltList::from(out)))
        }
        _ => Err(form("a list is needed here")),
    }
}

fn form(text: &str) -> Fault {
    Fault::Form(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decimal_field_takes_a_float_as_mongodb_does() {
        let value = encode(Enc::Value(Kind::Decimal), &Datum::Float(10.5)).expect("a value");
        assert_eq!(value, string("10.5"));
        let key = encode(Enc::Sort, &Datum::Float(10.5)).expect("a key");
        assert_eq!(key, encode(Enc::Sort, &Datum::Text("10.5".into())).expect("a key"));
        assert!(encode(Enc::Value(Kind::Decimal), &Datum::Float(f64::NAN)).is_err());
    }

    #[test]
    fn bytes_are_a_byte_array() {
        let found = encode(Enc::Value(Kind::Bytes), &Datum::Bytes(vec![0, 255].into())).unwrap();
        assert!(matches!(found, BoltType::Bytes(bytes) if bytes.value.as_ref() == [0, 255]));
        assert!(encode(Enc::Value(Kind::Text), &Datum::Bytes(vec![0].into())).is_err());
    }
}
