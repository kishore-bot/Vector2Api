//! A time of day (RFC 3339 `partial-time`) and a duration (ISO 8601 as in RFC
//! 3339 appendix A, with a sign and a fraction of a second), each with the one
//! spelling that goes out.

use std::fmt::Write;

/// The spellings of a time that are read. The seconds may be left out.
pub const TIME_PATTERN: &str = r"^([01][0-9]|2[0-3]):[0-5][0-9](:[0-5][0-9](\.[0-9]{1,6})?)?$";
/// The spellings of a duration that are read.
pub const DURATION_PATTERN: &str = concat!(
    r"^-?P([0-9]+W",
    // Days, with or without a time.
    r"|[0-9]+D(T([0-9]+H([0-9]+M)?([0-9]+(\.[0-9]{1,6})?S)?|[0-9]+M([0-9]+(\.[0-9]{1,6})?S)?|[0-9]+(\.[0-9]{1,6})?S))?",
    // A time alone.
    r"|T([0-9]+H([0-9]+M)?([0-9]+(\.[0-9]{1,6})?S)?|[0-9]+M([0-9]+(\.[0-9]{1,6})?S)?|[0-9]+(\.[0-9]{1,6})?S))$",
);

const SECOND: i64 = 1_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// Why a text is not a time.
pub const NOT_A_TIME: &str = "must be a time of day like 14:30:00, without a zone";
/// Why a text is not a duration.
pub const NOT_A_DURATION: &str = "must be a duration like PT1H30M or P2DT3S";
const NO_MONTHS: &str = "cannot name years or months, because they are not always as long. Write days, such as P30D";
const TOO_LARGE: &str = "is a duration that is too large: at most 106751991 days";

/// The microseconds since midnight of `14:30`, `14:30:00` or `14:30:00.5`.
#[must_use]
pub fn time_of_day(text: &str) -> Option<i64> {
    let two = |pair: &[u8], below: i64| match *pair {
        [a, b] if a.is_ascii_digit() && b.is_ascii_digit() => {
            Some(i64::from(a - b'0') * 10 + i64::from(b - b'0')).filter(|n| *n < below)
        }
        _ => None,
    };
    let bytes = text.as_bytes();
    let (head, rest) = bytes.split_at_checked(5)?;
    if head[2] != b':' {
        return None;
    }
    let mut micros = two(&head[..2], 24)? * HOUR + two(&head[3..], 60)? * MINUTE;
    if let [b':', rest @ ..] = rest {
        let (seconds, rest) = rest.split_at_checked(2)?;
        micros += two(seconds, 60)? * SECOND;
        match rest {
            [] => {}
            [b'.', digits @ ..] => micros += fraction(digits)?,
            _ => return None,
        }
    } else if !rest.is_empty() {
        return None;
    }
    Some(micros)
}

/// One to six digits after the point, as microseconds.
fn fraction(digits: &[u8]) -> Option<i64> {
    if !(1..=6).contains(&digits.len()) || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some((0..6).fold(0, |all, at| all * 10 + digits.get(at).map_or(0, |b| i64::from(b - b'0'))))
}

/// `HH:MM:SS`, and six digits more when there is a fraction, as Python writes it.
/// Texts in this form sort as the times do. `micros` is below one day.
#[must_use]
pub fn time_text(micros: i64) -> String {
    let mut text = format!("{:02}:{:02}:{:02}", micros / HOUR, micros % HOUR / MINUTE, micros % MINUTE / SECOND);
    if micros % SECOND != 0 {
        let _ = write!(text, ".{:06}", micros % SECOND);
    }
    text
}

/// The microseconds of a duration.
///
/// # Errors
/// The text to show: it is not a duration, names years or months, or is larger
/// than 64 bits of microseconds.
pub fn parse_duration(text: &str) -> Result<i64, &'static str> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let mut rest = rest.strip_prefix('P').ok_or(NOT_A_DURATION)?.as_bytes();
    // The units that may still come, largest first.
    let mut units: &[(u8, i64)] = &[(b'W', 7 * DAY), (b'D', DAY)];
    let mut total: u64 = 0;
    let mut parts = 0;
    let mut in_time = false;
    while !rest.is_empty() {
        if let [b'T', after @ ..] = rest {
            if in_time || after.is_empty() {
                return Err(NOT_A_DURATION);
            }
            in_time = true;
            units = &[(b'H', HOUR), (b'M', MINUTE), (b'S', SECOND)];
            rest = after;
            continue;
        }
        let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return Err(NOT_A_DURATION);
        }
        let number = rest[..digits].iter().try_fold(0_u64, |n, b| {
            n.checked_mul(10)?.checked_add(u64::from(b - b'0'))
        });
        rest = &rest[digits..];
        let mut part = 0;
        let pointed = rest.first() == Some(&b'.');
        if pointed {
            let more = rest[1..].iter().take_while(|b| b.is_ascii_digit()).count();
            part = fraction(&rest[1..1 + more]).ok_or(NOT_A_DURATION)?;
            rest = &rest[1 + more..];
        }
        let Some((&unit, after)) = rest.split_first() else {
            return Err(NOT_A_DURATION);
        };
        if unit == b'Y' || (unit == b'M' && !in_time) {
            return Err(NO_MONTHS);
        }
        let at = units.iter().position(|one| one.0 == unit).ok_or(NOT_A_DURATION)?;
        if pointed && unit != b'S' {
            return Err(NOT_A_DURATION);
        }
        let size = units[at].1.unsigned_abs();
        total = number
            .and_then(|n| n.checked_mul(size))
            .and_then(|n| n.checked_add(part.unsigned_abs()))
            .and_then(|n| n.checked_add(total))
            .ok_or(TOO_LARGE)?;
        units = &units[at + 1..];
        rest = after;
        // Weeks stand alone.
        if unit == b'W' && (!rest.is_empty()) {
            return Err(NOT_A_DURATION);
        }
        parts += 1;
    }
    if parts == 0 {
        return Err(NOT_A_DURATION);
    }
    match negative {
        true => 0_i64.checked_sub_unsigned(total).ok_or(TOO_LARGE),
        false => i64::try_from(total).map_err(|_| TOO_LARGE),
    }
}

/// The one spelling of a duration: `PT0S`, `P2DT3S`, `-PT1H30M`, `PT0.5S`.
#[must_use]
pub fn duration_text(micros: i64) -> String {
    let mut text = String::from(if micros < 0 { "-P" } else { "P" });
    let mut rest = micros.unsigned_abs();
    let days = rest / DAY.unsigned_abs();
    rest %= DAY.unsigned_abs();
    if days != 0 {
        let _ = write!(text, "{days}D");
    }
    if rest == 0 && days != 0 {
        return text;
    }
    text.push('T');
    let (hours, minutes) = (rest / HOUR.unsigned_abs(), rest % HOUR.unsigned_abs() / MINUTE.unsigned_abs());
    let (seconds, part) = (rest % MINUTE.unsigned_abs() / SECOND.unsigned_abs(), rest % SECOND.unsigned_abs());
    if hours != 0 {
        let _ = write!(text, "{hours}H");
    }
    if minutes != 0 {
        let _ = write!(text, "{minutes}M");
    }
    if part != 0 {
        let six = format!("{part:06}");
        let _ = write!(text, "{seconds}.{}S", six.trim_end_matches('0'));
    } else if seconds != 0 || (hours == 0 && minutes == 0) {
        let _ = write!(text, "{seconds}S");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{DURATION_PATTERN, duration_text, parse_duration, time_of_day, time_text};

    #[test]
    fn a_time_has_one_spelling_that_sorts() {
        for (read, written) in [
            ("00:00", "00:00:00"),
            ("14:30", "14:30:00"),
            ("14:30:00.5", "14:30:00.500000"),
            ("23:59:59.999999", "23:59:59.999999"),
        ] {
            assert_eq!(time_of_day(read).map(time_text).as_deref(), Some(written), "{read}");
        }
        for wrong in ["", "24:00", "12:60", "12:00:60", "1:00", "12:00Z", "12:00+01:00", "12:00:00.", "12:00:00.1234567", "12-00", "12:00 ", "é:00"] {
            assert_eq!(time_of_day(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_duration_is_read_and_written_in_one_form() {
        for (read, written) in [
            ("PT1H30M", "PT1H30M"),
            ("P2DT3S", "P2DT3S"),
            ("PT0.5S", "PT0.5S"),
            ("PT0S", "PT0S"),
            ("P0D", "PT0S"),
            ("-PT0S", "PT0S"),
            ("PT5400S", "PT1H30M"),
            ("PT36H", "P1DT12H"),
            ("P2W", "P14D"),
            ("-P1DT0.000001S", "-P1DT0.000001S"),
            ("PT1H5S", "PT1H5S"),
        ] {
            assert_eq!(parse_duration(read).map(duration_text).as_deref(), Ok(written), "{read}");
        }
        for wrong in ["", "P", "PT", "P1", "1D", "+P1D", "P1DT", "PT1.5H", "PT1S1M", "P1WT1H", "P1W1D", "P1D1D", "pt1s", "PT.5S"] {
            assert!(parse_duration(wrong).is_err(), "{wrong}");
        }
        let pattern = regex::Regex::new(DURATION_PATTERN).expect("a pattern");
        for read in ["PT1H30M", "P2DT3S", "PT0.5S", "P2W", "-P1D", "PT1H5S", "P1DT2M", "PT36H"] {
            assert!(pattern.is_match(read) && parse_duration(read).is_ok(), "{read}");
        }
        for wrong in ["", "P", "PT", "P1", "1D", "+P1D", "P1DT", "PT1.5H", "PT1S1M", "P1WT1H", "P1W1D", "pt1s", "PT.5S"] {
            assert!(!pattern.is_match(wrong), "{wrong}");
        }
        assert!(parse_duration("P1Y").is_err_and(|why| why.contains("months")));
        assert!(parse_duration("P1M").is_err_and(|why| why.contains("months")));
    }

    #[test]
    fn the_largest_duration_is_that_of_64_bits() {
        for micros in [i64::MAX, i64::MIN, i64::MIN + 1] {
            assert_eq!(parse_duration(&duration_text(micros)), Ok(micros));
        }
        for wrong in ["P106751992D", "PT9999999999999999999999S", "P99999999999999999999999W"] {
            assert!(parse_duration(wrong).is_err_and(|why| why.contains("too large")), "{wrong}");
        }
    }
}
