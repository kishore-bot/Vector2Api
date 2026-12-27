//! One stored cell as JSON, by the kind of its column and never by the type that
//! SQLite reports. The bytes are the ones the engine writes for the same Python value.

use rusqlite::types::Value;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_schema::Value as Json;
use v2_schema::json::{write_str, write_value};

use crate::time;

/// Writes one cell.
///
/// # Errors
/// The cell does not have the form of its kind, or it is NaN or infinity.
pub fn write(kind: Kind, cell: &Value, out: &mut Vec<u8>) -> Result<(), Fault> {
    match (cell, kind) {
        (Value::Null, _) => out.extend_from_slice(b"null"),
        (Value::Integer(flag), Kind::Bool) => {
            out.extend_from_slice(if *flag == 0 { b"false" } else { b"true" });
        }
        (Value::Integer(number), Kind::Float) => write_value(out, &Json::Float(*number as f64)),
        (Value::Integer(number), _) => write_value(out, &Json::Int(*number)),
        (Value::Real(number), _) if number.is_finite() => write_value(out, &Json::Float(*number)),
        (Value::Real(_), _) => return Err(Fault::Broken("NaN and infinity have no JSON form".into())),
        (Value::Text(text), Kind::Time) => time::write_json(text, out)?,
        // A JSON column holds the text the engine wrote: it is copied as it is.
        (Value::Text(text), Kind::Json) => out.extend_from_slice(text.as_bytes()),
        (Value::Text(_), Kind::Bytes) => return Err(Fault::Form("a bytes column holds a text".into())),
        (Value::Text(text), _) => write_str(out, text),
        (Value::Blob(raw), Kind::Bytes) => v2_schema::base64url::write_bytes(out, raw),
        (Value::Blob(_), _) => return Err(Fault::Form("a column that is not bytes holds bytes".into())),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bools_are_written_by_their_kind() {
        let mut out = Vec::new();
        write(Kind::Bool, &Value::Integer(1), &mut out).unwrap();
        write(Kind::Bool, &Value::Integer(0), &mut out).unwrap();
        write(Kind::Bool, &Value::Null, &mut out).unwrap();
        assert_eq!(out, b"truefalsenull");
    }

    #[test]
    fn a_decimal_is_a_quoted_text_and_a_float_has_a_point() {
        let mut out = Vec::new();
        write(Kind::Decimal, &Value::Text("12.5".into()), &mut out).unwrap();
        out.push(b' ');
        write(Kind::Float, &Value::Real(2.0), &mut out).unwrap();
        assert_eq!(out, b"\"12.5\" 2.0");
    }

    #[test]
    fn nan_is_refused() {
        assert!(write(Kind::Float, &Value::Real(f64::NAN), &mut Vec::new()).is_err());
    }
}
