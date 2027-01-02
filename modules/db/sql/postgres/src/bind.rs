//! Values on their way into a statement. The server says which type each place
//! has; a value that does not fit it is an error, never a changed value.

use std::error::Error as StdError;
use std::fmt::Write as _;

use bytes::{BufMut, BytesMut};
use tokio_postgres::types::{Format, IsNull, Kind, ToSql, Type, to_sql_checked};
use v2_db::datum::Datum;

use crate::text;

/// Microseconds from 1970 to 2000, the start of PostgreSQL's time.
pub(crate) const PG_EPOCH_MICROS: i64 = 946_684_800_000_000;

/// A value in the form that goes over the network.
#[derive(Debug, PartialEq)]
pub(crate) enum Wire<'a> {
    Null,
    Bool(bool),
    Int2(i16),
    Int4(i32),
    Int8(i64),
    Float4(f32),
    Float8(f64),
    /// PostgreSQL reads the text, so a date, a UUID or a decimal keeps every digit.
    Text(&'a str),
    /// Text that we made, such as a decimal from an integer.
    Made(String),
    Bytes(&'a [u8]),
    /// Microseconds since 2000, UTC, as PostgreSQL stores a time.
    Micros(i64),
}

/// Pairs one datum with the type that the statement expects in its place.
///
/// # Errors
/// The value does not suit the type, or a text has a zero byte.
pub(crate) fn wire<'a>(datum: &'a Datum, ty: &Type) -> Result<Wire<'a>, String> {
    // A domain is a type with extra checks, and the server does those.
    if let Kind::Domain(inner) = ty.kind() {
        return wire(datum, inner);
    }
    let wrong = |what: &str| Err(format!("{what} does not suit the type {ty}"));
    match datum {
        Datum::Null => Ok(Wire::Null),
        Datum::Bool(flag) if *ty == Type::BOOL => Ok(Wire::Bool(*flag)),
        Datum::Bool(_) => wrong("a bool"),
        Datum::Int(n) | Datum::Duration(n) => match *ty {
            Type::INT2 => i16::try_from(*n)
                .map(Wire::Int2)
                .map_err(|_| too_large(ty)),
            Type::INT4 => i32::try_from(*n)
                .map(Wire::Int4)
                .map_err(|_| too_large(ty)),
            Type::INT8 => Ok(Wire::Int8(*n)),
            Type::NUMERIC => Ok(Wire::Made(n.to_string())),
            // Exact up to 2^53 (f64) and 2^24 (f32); above that a float would round.
            Type::FLOAT8 if n.unsigned_abs() <= 1 << 53 => Ok(Wire::Float8(*n as f64)),
            Type::FLOAT4 if n.unsigned_abs() <= 1 << 24 => Ok(Wire::Float4(*n as f32)),
            Type::FLOAT4 | Type::FLOAT8 => Err(too_large(ty)),
            _ => wrong("an integer"),
        },
        Datum::Float(n) => match *ty {
            Type::FLOAT8 => Ok(Wire::Float8(*n)),
            Type::FLOAT4 if n.is_finite() && n.abs() <= f64::from(f32::MAX) => {
                Ok(Wire::Float4(*n as f32))
            }
            Type::NUMERIC if n.is_finite() => Ok(Wire::Made(n.to_string())),
            _ => wrong("a float"),
        },
        Datum::Text(text) => match *ty {
            // "5" for a number is a mistake in the program, so say so.
            Type::BOOL | Type::INT2 | Type::INT4 | Type::INT8 | Type::FLOAT4 | Type::FLOAT8 => {
                wrong("a text")
            }
            _ if matches!(ty.kind(), Kind::Array(_)) => wrong("a text"),
            _ if text.contains('\0') => Err("PostgreSQL cannot store a text with a zero byte".into()),
            _ => Ok(Wire::Text(text)),
        },
        Datum::Time(micros) => match *ty {
            // PostgreSQL would take it, but Python cannot read the row again.
            Type::TIMESTAMPTZ | Type::TIMESTAMP if !PYTHON_TIMES.contains(micros) => {
                Err("the year of the time is outside 1 to 9999".into())
            }
            Type::TIMESTAMPTZ | Type::TIMESTAMP => micros
                .checked_sub(PG_EPOCH_MICROS)
                .map(Wire::Micros)
                .ok_or_else(|| too_large(ty)),
            _ => wrong("a time"),
        },
        Datum::Bytes(raw) if *ty == Type::BYTEA => Ok(Wire::Bytes(raw)),
        Datum::Bytes(_) => wrong("bytes"),
        Datum::List(items) => match ty.kind() {
            Kind::Array(item) => list(items, item),
            _ => wrong("a list"),
        },
    }
}

/// 0001-01-01 to the last microsecond of 9999-12-31, UTC, since 1970.
const PYTHON_TIMES: std::ops::RangeInclusive<i64> = -62_135_596_800_000_000..=253_402_300_799_999_999;

fn too_large(ty: &Type) -> String {
    format!("the number or time is too large for the type {ty}")
}

/// An array as PostgreSQL reads it: `{"a","b\"c",NULL}`. Every item is checked
/// with the item type, the same way as a single value.
fn list<'a>(items: &'a [Datum], item: &Type) -> Result<Wire<'a>, String> {
    if *item == Type::BOX {
        // A box is written with `;` between two points, which splits a list.
        return Err("a list of boxes is not supported; store the points".into());
    }
    let mut out = String::from("{");
    for (i, datum) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match wire(datum, item)? {
            Wire::Null => out.push_str("NULL"),
            Wire::Bool(flag) => out.push(if flag { 't' } else { 'f' }),
            Wire::Int2(n) => {
                let _ = write!(out, "{n}");
            }
            Wire::Int4(n) => {
                let _ = write!(out, "{n}");
            }
            Wire::Int8(n) => {
                let _ = write!(out, "{n}");
            }
            Wire::Float4(n) => {
                let _ = write!(out, "{n}");
            }
            Wire::Float8(n) => {
                let _ = write!(out, "{n}");
            }
            Wire::Text(text) => quote(&mut out, text),
            Wire::Made(text) => quote(&mut out, &text),
            Wire::Micros(micros) => {
                let text = text::timestamp(&micros.to_be_bytes(), true)
                    .ok_or_else(|| "a time is outside the years 1 to 9999".to_owned())?;
                quote(&mut out, &text);
            }
            // The text form of `bytea`; `quote` doubles the backslash for the array.
            Wire::Bytes(raw) => quote(&mut out, &format!("\\x{}", v2_db::json::hex(raw))),
        }
    }
    out.push('}');
    Ok(Wire::Made(out))
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

impl ToSql for Wire<'_> {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
        match self {
            Self::Null => return Ok(IsNull::Yes),
            Self::Bool(flag) => out.put_u8(u8::from(*flag)),
            Self::Int2(n) => out.put_i16(*n),
            Self::Int4(n) => out.put_i32(*n),
            Self::Int8(n) => out.put_i64(*n),
            Self::Float4(n) => out.put_f32(*n),
            Self::Float8(n) => out.put_f64(*n),
            Self::Text(text) => out.put_slice(text.as_bytes()),
            Self::Made(text) => out.put_slice(text.as_bytes()),
            Self::Bytes(raw) => out.put_slice(raw),
            Self::Micros(micros) => out.put_i64(*micros),
        }
        Ok(IsNull::No)
    }

    /// `wire` has looked at the type already.
    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        match self {
            // Text goes as the server reads it: a UUID, a date or a number.
            Self::Text(_) | Self::Made(_) => Format::Text,
            _ => Format::Binary,
        }
    }

    to_sql_checked!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_byte_in_a_text_is_refused() {
        let datum = Datum::Text("a\0b".into());
        assert!(wire(&datum, &Type::TEXT).is_err());
        let list = Datum::List(vec![Datum::Text("a\0b".into())].into());
        assert!(wire(&list, &Type::TEXT_ARRAY).is_err());
    }

    #[test]
    fn a_list_is_an_array_literal_with_quotes() {
        let list = Datum::List(vec![Datum::Text("a\"b".into()), Datum::Null].into());
        match wire(&list, &Type::TEXT_ARRAY) {
            Ok(Wire::Made(text)) => assert_eq!(text, "{\"a\\\"b\",NULL}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_time_is_microseconds_from_2000() {
        let unix = PG_EPOCH_MICROS;
        let datum = Datum::Time(unix);
        assert_eq!(wire(&datum, &Type::TIMESTAMPTZ), Ok(Wire::Micros(0)));
    }

    #[test]
    fn a_time_whose_year_in_utc_python_cannot_show_is_refused() {
        // 0001-01-01T00:00:00+23:00 and 9999-12-31T23:59:59-23:00, as the request says them.
        for micros in [-62_135_679_600_000_000, 253_402_383_599_000_000] {
            assert!(wire(&Datum::Time(micros), &Type::TIMESTAMPTZ).is_err(), "{micros}");
        }
        for micros in [-62_135_596_800_000_000, 253_402_300_799_999_999] {
            assert!(wire(&Datum::Time(micros), &Type::TIMESTAMPTZ).is_ok(), "{micros}");
        }
    }
}

#[cfg(test)]
mod bytes_tests {
    use super::*;

    #[test]
    fn a_list_of_bytes_is_an_array_of_bytea_texts() {
        let list = Datum::List(vec![Datum::Bytes(vec![0, 255].into())].into());
        match wire(&list, &Type::BYTEA_ARRAY) {
            Ok(Wire::Made(text)) => assert_eq!(text, "{\"\\\\x00ff\"}"),
            other => panic!("{other:?}"),
        }
    }
}
