//! JSON of values, written straight into a buffer. The bytes are the ones the
//! engine writes for the same Python value: the text and number writers come
//! from `v2_schema`, so there is one writer for all of them.

use v2_schema::Value;
use v2_schema::json as schema;

use crate::datum::Datum;
use crate::driver::Fault;

/// Bytes as hex digits, for a database that reads them out of a text.
#[must_use]
pub fn hex(raw: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(raw.len() * 2);
    for byte in raw {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    out
}

/// The key of an object field: `"name":`, escaped once at startup.
#[must_use]
pub fn key(name: &str) -> Box<[u8]> {
    let mut out = Vec::with_capacity(name.len() + 3);
    schema::write_str(&mut out, name);
    out.push(b':');
    out.into_boxed_slice()
}

/// One value as JSON. Bytes are base64url. A NaN, an infinity and a time outside
/// the years 1 to 9999 have no JSON form the engine writes, so they are faults.
///
/// # Errors
/// The value cannot be written as JSON.
pub fn datum(value: &Datum, out: &mut Vec<u8>) -> Result<(), Fault> {
    match value {
        Datum::Null => out.extend_from_slice(b"null"),
        Datum::Bool(flag) => schema::write_value(out, &Value::Bool(*flag)),
        Datum::Int(number) => schema::write_value(out, &Value::Int(*number)),
        Datum::Float(number) if number.is_finite() => {
            schema::write_value(out, &Value::Float(*number));
        }
        Datum::Float(_) => return Err(Fault::Broken("NaN or infinity has no JSON form".into())),
        Datum::Text(text) => schema::write_str(out, text),
        Datum::Bytes(raw) => v2_schema::base64url::write_bytes(out, raw),
        Datum::Time(micros) => schema::write_str(out, &time_text(*micros)?),
        Datum::List(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                datum(item, out)?;
            }
            out.push(b']');
        }
    }
    Ok(())
}

/// A time as Python's `isoformat()` writes an aware UTC datetime. The microseconds
/// come only when they are not 0, always with 6 digits.
///
/// # Errors
/// The time is outside the years 1 to 9999, which Python cannot show.
pub fn time_text(micros: i64) -> Result<String, Fault> {
    const DAY: i64 = 86_400_000_000;
    let days = micros.div_euclid(DAY);
    let rest = micros.rem_euclid(DAY);
    let (year, month, day) = civil(days);
    if !(1..=9999).contains(&year) {
        return Err(Fault::Form(format!("the year {year} is outside 1 to 9999")));
    }
    let seconds = rest / 1_000_000;
    let fraction = rest % 1_000_000;
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let mut text = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
    if fraction != 0 {
        text.push_str(&format!(".{fraction:06}"));
    }
    text.push_str("+00:00");
    Ok(text)
}

/// The civil date of a day count since 1970-01-01 (proleptic Gregorian).
fn civil(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
