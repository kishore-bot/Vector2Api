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
        // A sum of large rows is one: the caller's numbers, not a broken database.
        Datum::Float(_) => return Err(Fault::Form("NaN or infinity has no JSON form".into())),
        Datum::Text(text) => schema::write_str(out, text),
        Datum::Bytes(raw) => v2_schema::base64url::write_bytes(out, raw),
        Datum::Time(micros) => write_time(out, *micros)?,
        Datum::Duration(micros) => schema::write_str(out, &v2_schema::duration_text(*micros)),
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
    let mut out = Vec::with_capacity(TIME_MOST);
    push_time(&mut out, micros)?;
    Ok(String::from_utf8(out).unwrap_or_default())
}

/// The longest text of a time: `2026-12-27T18:30:00.123456+00:00`.
const TIME_MOST: usize = 32;

/// A time as a JSON string, straight into the answer. It holds nothing to escape.
///
/// # Errors
/// As [`time_text`].
pub fn write_time(out: &mut Vec<u8>, micros: i64) -> Result<(), Fault> {
    out.reserve(TIME_MOST + 2);
    out.push(b'"');
    push_time(out, micros)?;
    out.push(b'"');
    Ok(())
}

/// Writes nothing when it is refused.
fn push_time(out: &mut Vec<u8>, micros: i64) -> Result<(), Fault> {
    const DAY: i64 = 86_400_000_000;
    push_day(out, micros.div_euclid(DAY))?;
    let rest = micros.rem_euclid(DAY);
    let (seconds, fraction) = (rest / 1_000_000, rest % 1_000_000);
    out.push(b'T');
    pair(out, seconds / 3600);
    out.push(b':');
    pair(out, seconds / 60 % 60);
    out.push(b':');
    pair(out, seconds % 60);
    if fraction != 0 {
        out.push(b'.');
        pair(out, fraction / 10_000);
        pair(out, fraction / 100 % 100);
        pair(out, fraction % 100);
    }
    out.extend_from_slice(b"+00:00");
    Ok(())
}

/// `2026-12-27` of a day count since 1970-01-01.
///
/// # Errors
/// The day is outside the years 1 to 9999, which Python cannot show.
pub fn push_day(out: &mut Vec<u8>, days: i64) -> Result<(), Fault> {
    let (year, month, day) = civil(days);
    if !(1..=9999).contains(&year) {
        return Err(Fault::Form(format!("the year {year} is outside 1 to 9999")));
    }
    pair(out, year / 100);
    pair(out, year % 100);
    out.push(b'-');
    pair(out, month);
    out.push(b'-');
    pair(out, day);
    Ok(())
}

/// Two digits of a number from 0 to 99.
fn pair(out: &mut Vec<u8>, number: i64) {
    let digit = |one: i64| b'0' + u8::try_from(one % 10).unwrap_or(0);
    out.extend_from_slice(&[digit(number / 10), digit(number)]);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The plain way with `format!`, which the fast one must equal.
    fn plain(micros: i64) -> Option<String> {
        const DAY: i64 = 86_400_000_000;
        let (year, month, day) = civil(micros.div_euclid(DAY));
        let rest = micros.rem_euclid(DAY);
        let (seconds, fraction) = (rest / 1_000_000, rest % 1_000_000);
        let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
        let mut text = format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}");
        if fraction != 0 {
            text.push_str(&format!(".{fraction:06}"));
        }
        (1..=9999).contains(&year).then_some(text + "+00:00")
    }

    #[test]
    fn a_time_is_written_as_format_writes_it() {
        // The first and the last moment, their neighbours, and moments all over the years.
        let edges = [-62_135_596_800_000_000, 253_402_300_799_999_999, 0, -1, 1, 999_999, 951_782_400_000_000];
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let spread = (0..200_000).map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 1).cast_signed() % 260_000_000_000_000_000 * if seed & 1 == 0 { 1 } else { -1 }
        });
        let near = edges.into_iter().flat_map(|edge| [edge - 1, edge, edge + 1]);
        let mut shown = 0;
        for micros in near.chain(spread).chain([i64::MIN, i64::MAX]) {
            let wanted = plain(micros);
            shown += u32::from(wanted.is_some());
            assert_eq!(time_text(micros).ok(), wanted, "{micros}");
            let mut out = Vec::new();
            let written = write_time(&mut out, micros).ok().and_then(|()| String::from_utf8(out).ok());
            assert_eq!(written, wanted.map(|text| format!("\"{text}\"")), "{micros}");
        }
        assert!(shown > 100_000, "most moments are inside the years: {shown}");
    }
}
