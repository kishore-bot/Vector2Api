//! JSON of values, byte for byte what the engine writes for the same Python value:
//! the writers come from `v2-schema` and `v2-db`. Two kinds of JSON meet here: the
//! arrays that a statement reads with JSON_TABLE (`write_list`), and the answers of a
//! result (`write_cell`). A JSON column is stored by the server, which sorts its
//! keys and adds spaces, so its text is only compacted here.

use mysql_async::Value;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_schema::Value as Json;
use v2_schema::json::{write_str, write_value};

use crate::time;
use crate::value::{check_decimal, datum};

/// A list of values of one kind as a JSON array, for JSON_TABLE. Each item is in
/// the form its column takes, so it compares and stores like a bound value.
///
/// # Errors
/// An item does not suit the kind, or has no JSON form.
pub fn write_list(items: &[Datum], kind: Kind, out: &mut Vec<u8>) -> Result<(), Fault> {
    out.push(b'[');
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_item(item, kind, out)?;
    }
    out.push(b']');
    Ok(())
}

/// One item of an array (or of a row of one).
///
/// # Errors
/// The item does not suit the kind, or has no JSON form.
pub fn write_item(item: &Datum, kind: Kind, out: &mut Vec<u8>) -> Result<(), Fault> {
    match item {
        Datum::Null => out.extend_from_slice(b"null"),
        // The column of JSON_TABLE is a LONGTEXT, so a document travels as a string.
        Datum::Text(document) if kind == Kind::Json => write_str(out, document),
        _ if kind == Kind::Json => return Err(Fault::Broken("a JSON value is not a document".into())),
        // 1 and 0: a TINYINT column of JSON_TABLE takes them on every server.
        Datum::Bool(flag) => out.push(if *flag { b'1' } else { b'0' }),
        Datum::Int(number) | Datum::Duration(number) => write_value(out, &Json::Int(*number)),
        Datum::Float(number) if number.is_finite() && kind == Kind::Decimal => {
            let text = number.to_string();
            check_decimal(&text)?;
            write_str(out, &text);
        }
        Datum::Float(number) if number.is_finite() => write_value(out, &Json::Float(*number)),
        Datum::Float(_) => return Err(Fault::Form("NaN and infinity have no JSON form".into())),
        Datum::Text(text) => {
            if kind == Kind::Decimal {
                check_decimal(text)?;
            }
            write_str(out, text);
        }
        Datum::Time(micros) => write_str(out, &time::stored_text(*micros)?),
        // As hex, which `json_rows` of the dialect reads.
        Datum::Bytes(raw) if kind == Kind::Bytes => write_str(out, &v2_db::json::hex(raw)),
        Datum::Bytes(_) => return Err(Fault::Form("bytes are not stored in this column".into())),
        Datum::List(_) => return Err(Fault::Broken("a list was given where one value belongs".into())),
    }
    Ok(())
}

/// One cell of a result as JSON. A JSON column is compacted from the server's text;
/// every other kind is a datum, written as the engine writes it.
///
/// # Errors
/// The value has no JSON form, or it does not fit its kind.
pub fn write_cell(kind: Kind, value: &Value, out: &mut Vec<u8>) -> Result<(), Fault> {
    if kind == Kind::Json {
        return match value {
            Value::Bytes(raw) => {
                let text = compact(raw)?;
                out.extend_from_slice(text.as_bytes());
                Ok(())
            }
            Value::NULL => {
                out.extend_from_slice(b"null");
                Ok(())
            }
            _ => Err(Fault::Form("a JSON column must hold text".into())),
        };
    }
    let cell = datum(kind, value)?;
    v2_db::json::datum(&cell, out)
}

/// The JSON text of a server value with the spaces outside strings removed. The
/// keys and their order are the server's, as they were in 1.0.0.
///
/// # Errors
/// The text is not UTF-8.
pub fn compact(raw: &[u8]) -> Result<String, Fault> {
    let text = std::str::from_utf8(raw).map_err(|_| Fault::Form("a JSON value is not text".into()))?;
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if !ch.is_whitespace() {
            out.push(ch);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_spacing_goes_but_strings_keep_theirs() {
        assert_eq!(compact(br#"{"a": 1, "b": "x y \" z"}"#).unwrap(), r#"{"a":1,"b":"x y \" z"}"#);
    }

    #[test]
    fn a_list_is_written_in_the_form_of_its_kind() {
        let mut out = Vec::new();
        write_list(&[Datum::Time(0), Datum::Null], Kind::Time, &mut out).unwrap();
        assert_eq!(out, br#"["1970-01-01 00:00:00.000000",null]"#.to_vec());
        out.clear();
        write_list(&[Datum::Bool(true), Datum::Bool(false)], Kind::Bool, &mut out).unwrap();
        assert_eq!(out, b"[1,0]".to_vec());
    }

    #[test]
    fn a_decimal_with_too_many_places_is_refused_in_a_list_too() {
        let mut out = Vec::new();
        assert!(write_list(&[Datum::Text("0.00000000001".into())], Kind::Decimal, &mut out).is_err());
    }

    #[test]
    fn a_document_travels_as_a_string_and_nothing_else_is_one() {
        let mut out = Vec::new();
        write_list(&[Datum::Text(r#"["a"]"#.into()), Datum::Null], Kind::Json, &mut out).unwrap();
        assert_eq!(out, br#"["[\"a\"]",null]"#.to_vec());
        assert!(write_list(&[Datum::Int(1)], Kind::Json, &mut Vec::new()).is_err());
    }

    #[test]
    fn nan_is_refused_in_a_list() {
        let mut out = Vec::new();
        assert!(write_list(&[Datum::Float(f64::NAN)], Kind::Float, &mut out).is_err());
    }
}
