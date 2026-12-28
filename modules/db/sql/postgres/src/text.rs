//! PostgreSQL's binary values as text. None means that the bytes are damaged,
//! or that Python and JSON have no such value, for example the date `infinity`.

use std::fmt::Write;

const DAY: i64 = 86_400_000_000; // in microseconds
/// Days from 0000-03-01 to 2000-01-01, where PostgreSQL starts to count.
const EPOCH: i64 = 730_425;

/// 16 bytes.
pub(crate) fn uuid(raw: &[u8]) -> Option<String> {
    let mut out = Vec::with_capacity(36);
    push_uuid(&mut out, raw)?;
    String::from_utf8(out).ok()
}

/// The same text, straight into an answer.
pub(crate) fn push_uuid(out: &mut Vec<u8>, raw: &[u8]) -> Option<()> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let raw: &[u8; 16] = raw.try_into().ok()?;
    for (i, byte) in raw.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push(b'-');
        }
        out.extend_from_slice(&[HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]);
    }
    Some(())
}

/// Microseconds since midnight as `HH:MM:SS[.ffffff]`. `24:00:00`, which
/// PostgreSQL also keeps, is no time of day here.
pub(crate) fn time_of_day(raw: &[u8]) -> Option<String> {
    let micros = i64::from_be_bytes(raw.try_into().ok()?);
    (0..DAY).contains(&micros).then(|| v2_schema::time_text(micros))
}

/// Days since 2000-01-01.
pub(crate) fn date(raw: &[u8]) -> Option<String> {
    day(i32::from_be_bytes(raw.try_into().ok()?).into())
}

/// Microseconds since 2000-01-01. `utc` adds the offset `+00:00`.
pub(crate) fn timestamp(raw: &[u8], utc: bool) -> Option<String> {
    let micros = i64::from_be_bytes(raw.try_into().ok()?);
    let mut out = day(micros.div_euclid(DAY))?;
    let time = micros.rem_euclid(DAY);
    let (seconds, micros) = (time / 1_000_000, time % 1_000_000);
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let _ = write!(out, "T{h:02}:{m:02}:{s:02}");
    if micros > 0 {
        let _ = write!(out, ".{micros:06}");
    }
    if utc {
        out.push_str("+00:00");
    }
    Some(out)
}

/// `2026-12-21`, for the years 1 to 9999.
fn day(since_2000: i64) -> Option<String> {
    // A year that starts in March has its leap day at the end, and 400 years
    // always have 146,097 days.
    let days = since_2000 + EPOCH;
    let (era, rest) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year = (rest - rest / 1460 + rest / 36_524 - rest / 146_096) / 365;
    let of_year = rest - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153; // 0 is March
    let d = of_year - (153 * month + 2) / 5 + 1;
    let m = if month < 10 { month + 3 } else { month - 9 };
    let y = era * 400 + year + i64::from(m <= 2);
    (1..=9999)
        .contains(&y)
        .then(|| format!("{y:04}-{m:02}-{d:02}"))
}

/// Digits to the base 10000, with the power of the first one.
pub(crate) fn numeric(raw: &[u8]) -> Option<String> {
    let (head, digits) = raw.split_at_checked(8)?;
    let word = |i: usize| u16::from_be_bytes([head[i], head[i + 1]]);
    let first = i32::from(word(2).cast_signed());
    let scale = usize::from(word(6));
    if digits.len() != usize::from(word(0)) * 2 || scale > 16_383 {
        return None;
    }
    // The digit for 10000^power. Those that are 0 at either end are left out.
    let digit = |power: i32| {
        let at = usize::try_from(first - power).ok()? * 2;
        let pair = digits.get(at..at + 2)?;
        Some(u16::from_be_bytes([pair[0], pair[1]]))
    };
    let mut out = match word(4) {
        0 => String::new(),
        0x4000 => String::from("-"),
        _ => return None, // not a number, or infinite
    };
    let _ = write!(out, "{}", digit(first.max(0)).unwrap_or(0));
    for power in (0..first).rev() {
        let _ = write!(out, "{:04}", digit(power).unwrap_or(0));
    }
    if scale > 0 {
        out.push('.');
        let end = out.len() + scale;
        let mut power = -1;
        while out.len() < end {
            let _ = write!(out, "{:04}", digit(power).unwrap_or(0));
            power -= 1;
        }
        out.truncate(end);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // `tests/postgres.rs` compares thousands of values with the server.

    #[test]
    fn damaged_bytes_are_refused() {
        for len in [0, 1, 3, 5, 7, 9, 15, 17] {
            let raw = vec![0; len];
            assert_eq!(uuid(&raw), None);
            assert_eq!(date(&raw), None);
            assert_eq!(timestamp(&raw, true), None);
            assert_eq!(numeric(&raw), None);
        }
        // Says two digits and has one.
        assert_eq!(numeric(&[0, 2, 0, 0, 0, 0, 0, 0, 0, 1]), None);
        // More decimals than PostgreSQL allows.
        assert_eq!(numeric(&[0, 0, 0, 0, 0, 0, 0xff, 0xff]), None);
    }

    #[test]
    fn only_years_that_python_has() {
        let shown = |days: i32| date(&days.to_be_bytes());
        assert_eq!(shown(0).as_deref(), Some("2000-01-01"));
        assert_eq!(shown(-730_119).as_deref(), Some("0001-01-01"));
        assert_eq!(shown(-730_120), None);
        assert_eq!(shown(2_921_939).as_deref(), Some("9999-12-31"));
        assert_eq!(shown(2_921_940), None);
        for odd in [i64::MIN, i64::MAX] {
            assert_eq!(timestamp(&odd.to_be_bytes(), true), None);
        }
    }
}
