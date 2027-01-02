//! A `Datum` in the stored form of 1.0.0, by the kind of its field. No value of
//! a request ever becomes an operator: values only stand under an operator that
//! we wrote, or under `$literal`.

use mongodb::bson::spec::BinarySubtype;
use mongodb::bson::{Binary, Bson, DateTime, Document};
use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::json::time_text;
use v2_db::model::Kind;

use crate::decimal;

fn wrong() -> Fault {
    Fault::Form("a value does not have the form of its field".into())
}

/// An int as pymongo stored it: 32 bits when it fits.
pub(crate) fn int(number: i64) -> Bson {
    i32::try_from(number).map_or(Bson::Int64(number), Bson::Int32)
}

/// Times are milliseconds in MongoDB: the rest is cut off (rounded down), in
/// writes and in filters alike.
fn time(micros: i64) -> Bson {
    Bson::DateTime(DateTime::from_millis(micros.div_euclid(1000)))
}

/// Midnight UTC of `YYYY-MM-DD`.
fn date(text: &str) -> Option<Bson> {
    let mut parts = text.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let of_era = y - era * 400;
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let of_year = (153 * shifted + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some(Bson::DateTime(DateTime::from_millis(days * 86_400_000)))
}

/// The value of a field of `kind`, ready for MongoDB.
pub(crate) fn bson(kind: Kind, value: &Datum) -> Result<Bson, Fault> {
    Ok(match (kind, value) {
        (_, Datum::Null) => Bson::Null,
        (Kind::Json, Datum::Text(text)) => json(text)?,
        (Kind::Json, _) => return Err(Fault::Broken("a JSON field arrives as the text of its document".into())),
        (Kind::Bool, Datum::Bool(flag)) => Bson::Boolean(*flag),
        (Kind::Int, Datum::Int(number)) => int(*number),
        (Kind::Duration, Datum::Duration(number)) => int(*number),
        // The one spelling, so that the texts sort as the times do.
        (Kind::TimeOfDay, Datum::Text(text)) => Bson::String(
            v2_schema::time_of_day(text).map(v2_schema::time_text).ok_or_else(wrong)?,
        ),
        #[allow(clippy::cast_precision_loss)]
        (Kind::Float, Datum::Int(number)) => Bson::Double(*number as f64),
        (Kind::Float, Datum::Float(number)) => Bson::Double(*number),
        (Kind::Decimal, Datum::Text(text)) => Bson::Decimal128(decimal::to_bson(text)?),
        (Kind::Decimal, Datum::Int(number)) => Bson::Decimal128(decimal::to_bson(&number.to_string())?),
        (Kind::Decimal, Datum::Float(number)) => Bson::Decimal128(decimal::to_bson(&number.to_string())?),
        (Kind::Text, Datum::Text(text)) => Bson::String(text.to_string()),
        // One form, so that a UUID in upper case finds its row.
        (Kind::Uuid, Datum::Text(text)) => Bson::String(text.to_ascii_lowercase()),
        (Kind::Date, Datum::Text(text)) => date(text).ok_or_else(wrong)?,
        // MongoDB takes any year, but a row outside 1 to 9999 could not be read again.
        (Kind::Time, Datum::Time(micros)) => time_text(*micros).map(|_| time(*micros))?,
        (Kind::Bytes, Datum::Bytes(raw)) => Bson::Binary(Binary { subtype: BinarySubtype::Generic, bytes: raw.to_vec() }),
        _ => return Err(wrong()),
    })
}

/// The document of a JSON field, with native arrays and objects, as 1.0.0 stored it.
fn json(text: &str) -> Result<Bson, Fault> {
    let mut reader = serde_json::Deserializer::from_str(text);
    let parsed = Ordered.deserialize(&mut reader).map_err(|_| wrong())?;
    reader.end().map_err(|_| wrong())?;
    Ok(parsed)
}

/// JSON read into BSON by hand: the order of the keys stays, and a key such as
/// `$date` is a key and not extended JSON.
struct Ordered;

impl<'de> DeserializeSeed<'de> for Ordered {
    type Value = Bson;

    fn deserialize<D: serde::Deserializer<'de>>(self, from: D) -> Result<Bson, D::Error> {
        from.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Ordered {
    type Value = Bson;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Bson, E> {
        Ok(Bson::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Bson, E> {
        Ok(Bson::Boolean(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Bson, E> {
        Ok(int(value))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Bson, E> {
        i64::try_from(value).map(int).map_err(|_| E::custom("a number is too big"))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Bson, E> {
        Ok(Bson::Double(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Bson, E> {
        Ok(Bson::String(value.to_owned()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Bson, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = items.next_element_seed(Ordered)? {
            out.push(item);
        }
        Ok(Bson::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Bson, A::Error> {
        let mut out = Document::new();
        while let Some(name) = entries.next_key::<String>()? {
            let value = entries.next_value_seed(Ordered)?;
            out.insert(name, value);
        }
        Ok(Bson::Document(out))
    }
}

#[cfg(test)]
mod tests {
    use mongodb::bson::doc;

    use super::*;

    fn stored(text: &str) -> Option<Bson> {
        bson(Kind::Json, &Datum::Text(text.into())).ok()
    }

    #[test]
    fn a_time_python_cannot_show_is_not_stored() {
        for micros in [-62_135_679_600_000_000, 253_402_383_599_000_000] {
            assert!(bson(Kind::Time, &Datum::Time(micros)).is_err(), "{micros}");
        }
        assert!(bson(Kind::Time, &Datum::Time(253_402_300_799_999_999)).is_ok());
    }

    #[test]
    fn a_list_of_records_keeps_the_order_of_its_keys() {
        let found = stored(r#"[{"b":1,"a":[true,null]},{"b":2,"a":[]}]"#);
        let wanted = vec![
            Bson::Document(doc! { "b": 1, "a": [true, Bson::Null] }),
            Bson::Document(doc! { "b": 2, "a": [] }),
        ];
        // As text: the equality of documents does not look at the order of the keys.
        assert_eq!(found.map(|list| list.to_string()), Some(Bson::Array(wanted).to_string()));
    }

    #[test]
    fn a_dollar_key_is_a_key() {
        let found = stored(r#"{"$date":"x"}"#);
        assert_eq!(found, Some(Bson::Document(doc! { "$date": "x" })));
    }

    #[test]
    fn only_a_text_is_a_document() {
        assert!(matches!(bson(Kind::Json, &Datum::Int(1)), Err(Fault::Broken(_))));
        assert!(stored("{} {}").is_none());
    }
}

#[cfg(test)]
mod bytes_tests {
    use super::*;

    #[test]
    fn bytes_are_stored_as_binary() {
        let value = bson(Kind::Bytes, &Datum::Bytes(vec![0, 255].into())).unwrap();
        assert_eq!(value, Bson::Binary(Binary { subtype: BinarySubtype::Generic, bytes: vec![0, 255] }));
        assert!(bson(Kind::Bytes, &Datum::Text("x".into())).is_err());
    }
}
