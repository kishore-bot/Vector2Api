//! One cell as JSON, byte for byte what the engine writes for the same Python
//! value: the writers are the ones of `v2-schema`. Times are `isoformat()` in UTC,
//! floats are ryu, decimals are quoted plain digits, NaN and infinity are errors.

use tokio_postgres::types::Type;
use v2_db::driver::Fault;
use v2_db::json::{push_day, write_time};
use v2_schema::Value;
use v2_schema::json::{write_str, write_value};

use crate::bind::PG_EPOCH_MICROS;
use crate::text;

/// Writes one cell. `raw` None is NULL.
///
/// # Errors
/// The type has no JSON form here, the value is NaN or infinite, or the bytes are damaged.
pub(crate) fn write(ty: &Type, raw: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), Fault> {
    let Some(raw) = raw else {
        out.extend_from_slice(b"null");
        return Ok(());
    };
    let bad = || Fault::Form(format!("the value does not fit the type {ty}"));
    match *ty {
        Type::BOOL => match raw {
            [0] => out.extend_from_slice(b"false"),
            [1] => out.extend_from_slice(b"true"),
            _ => return Err(bad()),
        },
        Type::INT2 => write_value(out, &Value::Int(i64::from(i16::from_be_bytes(raw.try_into().map_err(|_| bad())?)))),
        Type::INT4 => write_value(out, &Value::Int(i64::from(i32::from_be_bytes(raw.try_into().map_err(|_| bad())?)))),
        Type::INT8 => write_value(out, &Value::Int(i64::from_be_bytes(raw.try_into().map_err(|_| bad())?))),
        Type::FLOAT4 => write_float(out, f64::from(f32::from_be_bytes(raw.try_into().map_err(|_| bad())?)))?,
        Type::FLOAT8 => write_float(out, f64::from_be_bytes(raw.try_into().map_err(|_| bad())?))?,
        // A decimal is a string in the engine's JSON, with its zeros at the end.
        Type::NUMERIC => {
            let digits = text::numeric(raw).ok_or_else(bad)?;
            write_str(out, &digits);
        }
        Type::JSON => out.extend_from_slice(raw),
        Type::JSONB => out.extend_from_slice(raw.strip_prefix(&[1]).ok_or_else(bad)?),
        Type::UUID => {
            out.push(b'"');
            text::push_uuid(out, raw).ok_or_else(bad)?;
            out.push(b'"');
        }
        Type::TIME => write_str(out, &text::time_of_day(raw).ok_or_else(bad)?),
        Type::DATE => {
            // Days since 2000-01-01, which is day 10,957 since 1970. It holds nothing to escape.
            let days = i64::from(i32::from_be_bytes(raw.try_into().map_err(|_| bad())?)) + 10_957;
            out.push(b'"');
            push_day(out, days)?;
            out.push(b'"');
        }
        // `isoformat()` in UTC: the text has 6 digits of microseconds only when they are not 0.
        Type::TIMESTAMP | Type::TIMESTAMPTZ => {
            let pg = i64::from_be_bytes(raw.try_into().map_err(|_| bad())?);
            let unix = pg.checked_add(PG_EPOCH_MICROS).ok_or_else(bad)?;
            write_time(out, unix)?;
        }
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => {
            let text = std::str::from_utf8(raw).map_err(|_| bad())?;
            write_str(out, text);
        }
        Type::BYTEA => v2_schema::base64url::write_bytes(out, raw),
        _ => return Err(Fault::Form(format!("the type {ty} has no JSON form here"))),
    }
    Ok(())
}

/// Like the engine: a float always has a point, and NaN or infinity is an error.
fn write_float(out: &mut Vec<u8>, n: f64) -> Result<(), Fault> {
    if !n.is_finite() {
        // The engine answers such a value with a server error, never with null.
        return Err(Fault::Broken("NaN and infinity have no JSON form".into()));
    }
    write_value(out, &Value::Float(n));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_uuids_are_the_text_of_the_slow_way() {
        for days in (-730_119..=2_921_939).step_by(37).chain([-730_120, 2_921_940, i32::MIN, i32::MAX]) {
            let raw = days.to_be_bytes();
            let mut out = Vec::new();
            let written = write(&Type::DATE, Some(&raw), &mut out).ok().and_then(|()| String::from_utf8(out).ok());
            assert_eq!(written, text::date(&raw).map(|text| format!("\"{text}\"")), "{days}");
        }
        let raw: Vec<u8> = (0..16).map(|one| one * 17).collect();
        let mut out = Vec::new();
        write(&Type::UUID, Some(&raw), &mut out).expect("a uuid");
        assert_eq!(out, b"\"00112233-4455-6677-8899-aabbccddeeff\"");
    }

    #[test]
    fn nulls_and_bools() {
        let mut out = Vec::new();
        write(&Type::BOOL, None, &mut out).unwrap();
        write(&Type::BOOL, Some(&[1]), &mut out).unwrap();
        assert_eq!(out, b"nulltrue".to_vec());
    }

    #[test]
    fn a_float_is_never_nan() {
        let mut out = Vec::new();
        assert!(write_float(&mut out, f64::NAN).is_err());
        assert!(write_float(&mut out, f64::INFINITY).is_err());
    }
}
