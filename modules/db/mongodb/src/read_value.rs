//! A stored value back to a `Datum`, or straight to the JSON of the answer. A
//! missing field reads as empty here; `rows` refuses it for a required field.

use mongodb::bson::raw::RawBsonRef;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::json::time_text;
use v2_db::model::Kind;
use v2_schema::Value;
use v2_schema::json::{write_str, write_value};

use crate::decimal;

fn wrong(name: &str) -> Fault {
    Fault::Form(format!("the stored {name} has another type than the field"))
}

fn micros(millis: i64) -> Result<i64, Fault> {
    millis.checked_mul(1000).ok_or_else(|| Fault::Form("a stored time is out of range".into()))
}

/// The date of a stored midnight, as `YYYY-MM-DD`.
fn date(millis: i64) -> Result<String, Fault> {
    let mut text = time_text(micros(millis)?)?;
    text.truncate(10);
    Ok(text)
}

/// The value of one field. `name` is for the message.
pub(crate) fn datum(kind: Kind, name: &str, raw: Option<RawBsonRef<'_>>) -> Result<Datum, Fault> {
    let Some(raw) = raw else { return Ok(Datum::Null) };
    Ok(match (kind, raw) {
        (_, RawBsonRef::Null | RawBsonRef::Undefined) => Datum::Null,
        (Kind::Json, raw) => {
            let mut out = Vec::new();
            json(raw, &mut out)?;
            Datum::Text(String::from_utf8(out).map_err(|_| wrong(name))?.into())
        }
        (Kind::Bool, RawBsonRef::Boolean(flag)) => Datum::Bool(flag),
        // A double here means a number overflowed 64 bits.
        (Kind::Int, RawBsonRef::Int32(number)) => Datum::Int(i64::from(number)),
        (Kind::Int | Kind::Duration, RawBsonRef::Int64(number)) => Datum::Int(number),
        (Kind::Duration, RawBsonRef::Int32(number)) => Datum::Int(i64::from(number)),
        (Kind::TimeOfDay, RawBsonRef::String(text)) => Datum::Text(text.into()),
        (Kind::Float, RawBsonRef::Double(number)) => Datum::Float(number),
        (Kind::Float, RawBsonRef::Int32(number)) => Datum::Float(f64::from(number)),
        #[allow(clippy::cast_precision_loss)]
        (Kind::Float, RawBsonRef::Int64(number)) => Datum::Float(number as f64),
        (Kind::Decimal, RawBsonRef::Decimal128(number)) => Datum::Text(decimal::plain(&number)?.into()),
        (Kind::Decimal | Kind::Text | Kind::Uuid, RawBsonRef::String(text)) => Datum::Text(text.into()),
        (Kind::Decimal, RawBsonRef::Int32(number)) => Datum::Text(number.to_string().into()),
        (Kind::Decimal, RawBsonRef::Int64(number)) => Datum::Text(number.to_string().into()),
        (Kind::Date, RawBsonRef::DateTime(at)) => Datum::Text(date(at.timestamp_millis())?.into()),
        (Kind::Time, RawBsonRef::DateTime(at)) => Datum::Time(micros(at.timestamp_millis())?),
        (Kind::Bytes, RawBsonRef::Binary(binary)) => Datum::Bytes(binary.bytes.into()),
        _ => return Err(wrong(name)),
    })
}

fn float(number: f64, out: &mut Vec<u8>) -> Result<(), Fault> {
    if !number.is_finite() {
        return Err(Fault::Broken("NaN and infinity have no JSON form".into()));
    }
    write_value(out, &Value::Float(number));
    Ok(())
}

/// The value of one field as JSON, without a copy for text.
pub(crate) fn write(kind: Kind, name: &str, raw: Option<RawBsonRef<'_>>, out: &mut Vec<u8>) -> Result<(), Fault> {
    let Some(raw) = raw else {
        out.extend_from_slice(b"null");
        return Ok(());
    };
    match (kind, raw) {
        (_, RawBsonRef::Null | RawBsonRef::Undefined) => out.extend_from_slice(b"null"),
        (Kind::Json, raw) => json(raw, out)?,
        (Kind::Text | Kind::Uuid | Kind::Decimal, RawBsonRef::String(text)) => write_str(out, text),
        (kind, raw) => v2_db::json::datum(&datum(kind, name, Some(raw))?, out)?,
    }
    Ok(())
}

/// A stored JSON value, with the keys in their stored order.
fn json(raw: RawBsonRef<'_>, out: &mut Vec<u8>) -> Result<(), Fault> {
    let damaged = || Fault::Form("a stored JSON value is damaged".into());
    match raw {
        RawBsonRef::Null | RawBsonRef::Undefined => out.extend_from_slice(b"null"),
        RawBsonRef::Boolean(flag) => write_value(out, &Value::Bool(flag)),
        RawBsonRef::Int32(number) => write_value(out, &Value::Int(i64::from(number))),
        RawBsonRef::Int64(number) => write_value(out, &Value::Int(number)),
        RawBsonRef::Double(number) => float(number, out)?,
        RawBsonRef::String(text) => write_str(out, text),
        RawBsonRef::DateTime(at) => write_str(out, &time_text(micros(at.timestamp_millis())?)?),
        RawBsonRef::Decimal128(number) => write_str(out, &decimal::plain(&number)?),
        RawBsonRef::Array(list) => {
            out.push(b'[');
            for (index, item) in list.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                json(item.map_err(|_| damaged())?, out)?;
            }
            out.push(b']');
        }
        RawBsonRef::Document(entries) => {
            out.push(b'{');
            for (index, entry) in entries.iter().enumerate() {
                let (name, value) = entry.map_err(|_| damaged())?;
                if index > 0 {
                    out.push(b',');
                }
                write_str(out, name.as_str());
                out.push(b':');
                json(value, out)?;
            }
            out.push(b'}');
        }
        _ => return Err(damaged()),
    }
    Ok(())
}
