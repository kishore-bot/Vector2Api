//! The kinds of a CSV cell, and the check of one text against its kind.
//!
//! The messages are the ones of the schema check of 1.0.0 for the same kinds. A
//! choice is not checked against its values here: the list of values is not sent.

use v2_sdk::Val;

pub(crate) const WHOLE: &str = "must be a whole number";
pub(crate) const NUMBER: &str = "must be a number";
pub(crate) const BOOL: &str = "must be true or false";
pub(crate) const DATE: &str = "must be a date like 2026-12-20";
pub(crate) const DATE_TIME: &str = "must be a time with an offset, like 2026-12-20T10:00:00Z";
pub(crate) const UUID: &str = "must be a UUID";
pub(crate) const DECIMAL: &str = "must be a decimal number, like 12.50";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    Int,
    Float,
    Str,
    Date,
    DateTime,
    TimeOfDay,
    Duration,
    Uuid,
    Decimal,
    Choice,
}

impl Kind {
    /// The name the Python side sends, for example `int`.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "bool" => Self::Bool,
            "int" => Self::Int,
            "float" => Self::Float,
            "str" => Self::Str,
            "date" => Self::Date,
            "datetime" => Self::DateTime,
            "timeofday" => Self::TimeOfDay,
            "duration" => Self::Duration,
            "uuid" => Self::Uuid,
            "decimal" => Self::Decimal,
            "choice" => Self::Choice,
            _ => return None,
        })
    }

    /// Text that a spreadsheet may run as a formula. Only these kinds get the quote.
    pub(crate) fn is_free_text(self) -> bool {
        matches!(self, Self::Str | Self::Choice)
    }
}

/// Checks one non-empty cell. Gives the typed value, or the message of the check.
pub(crate) fn check(kind: Kind, text: &str) -> Result<Val, &'static str> {
    match kind {
        Kind::Int => int(text).map(Val::Int).ok_or(WHOLE),
        Kind::Float => float(text).map(Val::Float).ok_or(NUMBER),
        Kind::Bool => match text.to_ascii_lowercase().as_str() {
            "true" => Ok(Val::Bool(true)),
            "false" => Ok(Val::Bool(false)),
            _ => Err(BOOL),
        },
        Kind::Str | Kind::Choice => Ok(Val::Text(text.to_owned())),
        Kind::Date => ok(date(text), text, DATE),
        Kind::DateTime => ok(date_time(text), text, DATE_TIME),
        Kind::TimeOfDay => v2_schema::time_of_day(text)
            .map(|micros| Val::Text(v2_schema::time_text(micros)))
            .ok_or(v2_schema::NOT_A_TIME),
        Kind::Duration => v2_schema::parse_duration(text).map(|micros| Val::Text(v2_schema::duration_text(micros))),
        Kind::Uuid => ok(uuid(text), text, UUID),
        Kind::Decimal => ok(decimal(text), text, DECIMAL),
    }
}

fn ok(valid: bool, text: &str, message: &'static str) -> Result<Val, &'static str> {
    if valid { Ok(Val::Text(text.to_owned())) } else { Err(message) }
}

/// `-?[0-9]{1,19}` that fits an `i64`.
fn int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || digits.len() > 19 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// `-?[0-9]{1,30}(\.[0-9]{1,30})?([eE][+-]?[0-9]{1,3})?`, as the 1.0.0 rule.
fn float(text: &str) -> Option<f64> {
    let (rest, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    if let Some(exponent) = exponent {
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
    }
    let unsigned = rest.strip_prefix('-').unwrap_or(rest);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let short = |part: &str| !part.is_empty() && part.len() <= 30 && part.bytes().all(|byte| byte.is_ascii_digit());
    if !short(whole) || fraction.is_some_and(|part| !short(part)) {
        return None;
    }
    text.parse().ok()
}

/// `YYYY-MM-DD`, with a real day of the month.
fn date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (number(&text[0..4]), number(&text[5..7]), number(&text[8..10])) else {
        return false;
    };
    (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
}

/// A date, then `T` or a space, then `HH:MM[:SS[.ffffff]]`, then `Z` or `+HH:MM`.
fn date_time(text: &str) -> bool {
    // Cut only between letters: a cell may hold any text.
    if text.len() < 17 || !text.is_ascii() || !date(&text[..10]) || !matches!(text.as_bytes()[10], b'T' | b't' | b' ') {
        return false;
    }
    let rest = &text[11..];
    let (clock, offset) = match rest.find(['Z', 'z', '+', '-']) {
        Some(at) => (&rest[..at], &rest[at..]),
        None => return false,
    };
    let offset_ok = matches!(offset, "Z" | "z") || (offset.len() == 6 && offset.as_bytes()[3] == b':' && clock_ok(&offset[1..], false));
    let (hms, fraction) = match clock.split_once('.') {
        Some((hms, fraction)) => (hms, Some(fraction)),
        None => (clock, None),
    };
    let fraction_ok = fraction.is_none_or(|part| (1..=6).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit()));
    offset_ok && fraction_ok && clock_ok(hms, true)
}

/// `HH:MM` or, when `seconds` is set, `HH:MM:SS`, with real clock values.
fn clock_ok(text: &str, seconds: bool) -> bool {
    let parts: Vec<&str> = text.split(':').collect();
    let count_ok = if seconds { (2..=3).contains(&parts.len()) } else { parts.len() == 2 };
    if !count_ok || parts.iter().any(|part| part.len() != 2) {
        return false;
    }
    let values: Option<Vec<u32>> = parts.iter().map(|part| number(part)).collect();
    match values.as_deref() {
        Some([hours, minutes]) => *hours <= 23 && *minutes <= 59,
        Some([hours, minutes, secs]) => *hours <= 23 && *minutes <= 59 && *secs <= 59,
        _ => false,
    }
}

/// 32 hex digits, with the forms Python's `UUID` accepts: hyphens, braces, `urn:uuid:`.
fn uuid(text: &str) -> bool {
    let cleaned = text.replace("urn:", "").replace("uuid:", "");
    let cleaned = cleaned.trim_matches(|character| character == '{' || character == '}').replace('-', "");
    cleaned.len() == 32 && cleaned.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// `[+-]?(digits[.digits?] | .digits)([eE][+-]?digits)?`, as Python's `Decimal` reads it.
fn decimal(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let exponent_ok = exponent.is_none_or(|part| {
        let digits = part.strip_prefix(['+', '-']).unwrap_or(part);
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    });
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok = (!whole.is_empty() || !fraction.is_empty()) && digits(whole) && digits(fraction);
    exponent_ok && mantissa_ok
}

/// Digits only, as a number. An empty or signed text gives `None`.
fn number(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, check};

    #[test]
    fn a_letter_of_many_bytes_is_a_wrong_cell_and_no_crash() {
        for kind in [Kind::Date, Kind::DateTime, Kind::TimeOfDay, Kind::Duration, Kind::Uuid, Kind::Decimal, Kind::Float] {
            for at in 0..12 {
                let text = format!("{}é{}", &"2026-12-31T"[..at.min(11)], "10:00:00+05:30");
                assert!(check(kind, &text).is_err(), "{kind:?} {text}");
            }
        }
        assert!(check(Kind::DateTime, "2026-12-31T10:00:00+05:30").is_ok());
    }
}
