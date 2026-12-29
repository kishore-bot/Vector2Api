//! Times as SQLite keeps them: fixed-width UTC text, `2026-12-24T10:00:00.000000Z`,
//! so the text order is the time order. The same text as 1.0.0 `codec.py`.

use v2_db::driver::Fault;

const DAY: i64 = 86_400_000_000;

/// The stored text of a time in microseconds since 1970.
///
/// # Errors
/// The year is outside 1 to 9999.
pub fn text(micros: i64) -> Result<String, Fault> {
    let (days, rest) = (micros.div_euclid(DAY), micros.rem_euclid(DAY));
    let (year, month, day) = civil(days);
    if !(1..=9999).contains(&year) {
        return Err(Fault::Form(format!("the year {year} is outside 1 to 9999")));
    }
    let seconds = rest / 1_000_000;
    let fraction = rest % 1_000_000;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{fraction:06}Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    ))
}

/// The microseconds of a stored time. Accepts the old `+00:00` form and a space
/// for the `T`, which rows of 0.2.0 may have.
#[must_use]
pub fn micros(stored: &str) -> Option<i64> {
    let b = stored.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<i64> {
        let part = stored.get(from..to)?;
        part.bytes().all(|c| c.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let rest = &stored[19..];
    let (fraction, suffix) = match rest.strip_prefix('.') {
        Some(tail) => {
            let digits = tail.get(..6)?;
            (number_of(digits)?, tail.get(6..)?)
        }
        None => (0, rest),
    };
    if suffix != "Z" && suffix != "+00:00" {
        return None;
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * DAY + hour * 3_600_000_000 + minute * 60_000_000 + second * 1_000_000 + fraction)
}

fn number_of(digits: &str) -> Option<i64> {
    (digits.bytes().all(|c| c.is_ascii_digit()) && !digits.is_empty()).then(|| digits.parse().ok())?
}

/// Writes a stored time as Python's `isoformat()` of an aware UTC time: the
/// microseconds only when they are not 0, and the offset `+00:00`.
///
/// # Errors
/// The text is not a stored time.
pub fn write_json(stored: &str, out: &mut Vec<u8>) -> Result<(), Fault> {
    let micros = micros(stored).ok_or_else(|| Fault::Form("a time column holds no time".into()))?;
    let (days, rest) = (micros.div_euclid(DAY), micros.rem_euclid(DAY));
    let (year, month, day) = civil(days);
    let seconds = rest / 1_000_000;
    let fraction = rest % 1_000_000;
    out.push(b'"');
    out.extend_from_slice(
        format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
            .as_bytes(),
    );
    if fraction != 0 {
        out.extend_from_slice(format!(".{fraction:06}").as_bytes());
    }
    out.extend_from_slice(b"+00:00\"");
    Ok(())
}

/// The civil date of a day count since 1970-01-01 (proleptic Gregorian).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// The day count since 1970-01-01 of a civil date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_round_trips_through_its_text() {
        let micros = 1_766_743_200_123_456_i64;
        let stored = text(micros).unwrap();
        assert_eq!(stored, "2025-12-26T10:00:00.123456Z");
        assert_eq!(super::micros(&stored), Some(micros));
    }

    #[test]
    fn json_drops_zero_microseconds_and_keeps_six_digits_otherwise() {
        let mut out = Vec::new();
        write_json("2026-12-26T10:00:00.000000Z", &mut out).unwrap();
        assert_eq!(out, b"\"2026-12-26T10:00:00+00:00\"");
        out.clear();
        write_json("2026-12-26T10:00:00.000500Z", &mut out).unwrap();
        assert_eq!(out, b"\"2026-12-26T10:00:00.000500+00:00\"");
    }

    #[test]
    fn the_epoch_is_day_zero() {
        assert_eq!(text(0).unwrap(), "1970-01-01T00:00:00.000000Z");
        assert_eq!(super::micros("1970-01-01T00:00:00.000000Z"), Some(0));
    }

    #[test]
    fn a_broken_text_is_not_a_time() {
        assert_eq!(super::micros("yesterday"), None);
        assert_eq!(super::micros("2026-12-26T10:00:00.1Z"), None);
    }
}
