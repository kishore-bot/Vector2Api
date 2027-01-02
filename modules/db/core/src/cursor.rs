//! The cursor of a page: an opaque text. It is the JSON list of the order values,
//! the key last, written in base64url without padding. The core reads it back by
//! the kinds of the order fields; anything else is refused, so a client cannot
//! make a page read other rows than the ones it was given.

use std::sync::Arc;

use crate::datum::Datum;
use crate::failure::Failure;
use crate::model::Kind;
use crate::program::CursorSpec;
use crate::seal::Keys;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn refused() -> Failure {
    Failure::refused("E_VALIDATION", "the cursor is not one of this list")
}

/// Writes the bytes in base64url, without padding.
pub fn encode_into(bytes: &[u8], out: &mut Vec<u8>) {
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        out.push(ALPHABET[usize::from(first >> 2)]);
        out.push(ALPHABET[usize::from(((first & 3) << 4) | (second >> 4))]);
        if chunk.len() > 1 {
            out.push(ALPHABET[usize::from(((second & 15) << 2) | (third >> 6))]);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[usize::from(third & 63)]);
        }
    }
}

/// Reads base64url text without padding. None when a character is not in the
/// alphabet, or the end is not as a writer leaves it.
#[must_use]
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for byte in text.bytes() {
        let value = ALPHABET.iter().position(|&letter| letter == byte)?;
        buffer = (buffer << 6) | u32::try_from(value).ok()?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xff).ok()?);
            buffer &= (1 << bits) - 1;
        }
    }
    // A whole letter left over, or bits that no byte takes: not our text.
    (bits < 6 && buffer == 0).then_some(out)
}

/// One value of the JSON list, before its kind is known.
enum Scalar {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
}

/// Reads a flat JSON list of scalars, as the cursor writes it.
fn parse_list(bytes: &[u8]) -> Option<Vec<Scalar>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut rest = text.strip_prefix('[')?;
    let mut items = Vec::new();
    if let Some(end) = rest.strip_prefix(']') {
        return end.is_empty().then_some(items);
    }
    loop {
        let (item, after) = parse_scalar(rest)?;
        items.push(item);
        rest = after;
        if let Some(end) = rest.strip_prefix(']') {
            return end.is_empty().then_some(items);
        }
        rest = rest.strip_prefix(',')?;
    }
}

fn parse_scalar(text: &str) -> Option<(Scalar, &str)> {
    if let Some(rest) = text.strip_prefix("null") {
        return Some((Scalar::Null, rest));
    }
    if let Some(rest) = text.strip_prefix("true") {
        return Some((Scalar::Bool(true), rest));
    }
    if let Some(rest) = text.strip_prefix("false") {
        return Some((Scalar::Bool(false), rest));
    }
    if let Some(body) = text.strip_prefix('"') {
        return parse_string(body).map(|(value, rest)| (Scalar::Text(value), rest));
    }
    let length = text
        .bytes()
        .take_while(|byte| byte.is_ascii_digit() || matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E'))
        .count();
    if length == 0 {
        return None;
    }
    let (number, rest) = text.split_at(length);
    Some((Scalar::Number(number.to_owned()), rest))
}

/// Reads a string body up to its closing quote, with the escapes that JSON writes.
fn parse_string(body: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = body.char_indices();
    while let Some((at, letter)) = chars.next() {
        match letter {
            '"' => return Some((out, &body[at + 1..])),
            '\\' => {
                let (_, escaped) = chars.next()?;
                match escaped {
                    '"' | '\\' | '/' => out.push(escaped),
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let mut code = 0_u32;
                        for _ in 0..4 {
                            let (_, hex) = chars.next()?;
                            code = code * 16 + hex.to_digit(16)?;
                        }
                        out.push(char::from_u32(code)?);
                    }
                    _ => return None,
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn datum(item: &Scalar, kind: Kind) -> Option<Datum> {
    Some(match (item, kind) {
        (Scalar::Null, _) => Datum::Null,
        (Scalar::Bool(flag), Kind::Bool) => Datum::Bool(*flag),
        (Scalar::Number(text), Kind::Int) => Datum::Int(text.parse().ok()?),
        (Scalar::Number(text), Kind::Duration) => Datum::Duration(text.parse().ok()?),
        (Scalar::Number(text), Kind::Float) => {
            let number: f64 = text.parse().ok()?;
            if !number.is_finite() {
                return None;
            }
            Datum::Float(number)
        }
        (Scalar::Text(text), Kind::Time) => Datum::Time(parse_time(text)?),
        // Plain digits: one database would take more, such as `NaN`, than another.
        (Scalar::Text(text), Kind::Decimal) if crate::decimal::is_plain(text) => Datum::Text(Arc::from(text.as_str())),
        (Scalar::Text(text), Kind::Text | Kind::Uuid | Kind::Date | Kind::TimeOfDay) => {
            Datum::Text(Arc::from(text.as_str()))
        }
        _ => return None,
    })
}

/// Reads a time as `json::time_text` writes it: UTC, with `+00:00`, and six
/// microsecond digits only when they are not 0.
fn parse_time(text: &str) -> Option<i64> {
    let body = text.strip_suffix("+00:00")?;
    let (stamp, fraction) = body.split_once('.').unwrap_or((body, ""));
    let micros: i64 = match fraction.len() {
        0 => 0,
        6 if fraction.bytes().all(|byte| byte.is_ascii_digit()) => fraction.parse().ok()?,
        _ => return None,
    };
    let (date, clock) = stamp.split_once('T')?;
    let mut day = date.split('-');
    let year: i64 = day.next()?.parse().ok()?;
    let month: i64 = day.next()?.parse().ok()?;
    let mday: i64 = day.next()?.parse().ok()?;
    let mut hms = clock.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    // A year outside this range is not ours, and could overflow the count below.
    if !(1..=9999).contains(&year) || hour < 0 || minute < 0 || second < 0 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last = match month {
        4 | 6 | 9 | 11 => 30,
        2 => 28 + i64::from(leap),
        _ => 31,
    };
    if !(1..=12).contains(&month) || !(1..=last).contains(&mday) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, mday);
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second;
    seconds.checked_mul(1_000_000)?.checked_add(micros)
}

/// The day count since 1970-01-01 of a civil date (the inverse of `json::time_text`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The values of a cursor text, one for each kind.
///
/// # Errors
/// The text is not a cursor of this list.
pub fn values(text: &str, kinds: &[Kind]) -> Result<Datum, Failure> {
    listed(&decode(text).ok_or_else(refused)?, kinds)
}

/// The values of the JSON list of a cursor.
fn listed(bytes: &[u8], kinds: &[Kind]) -> Result<Datum, Failure> {
    let items = parse_list(bytes).ok_or_else(refused)?;
    if items.len() != kinds.len() {
        return Err(refused());
    }
    let mut out = Vec::with_capacity(items.len());
    for (item, kind) in items.iter().zip(kinds) {
        out.push(datum(item, *kind).ok_or_else(refused)?);
    }
    // The key comes last and is never empty: an empty one would mean "first page".
    if matches!(out.last(), None | Some(Datum::Null)) {
        return Err(refused());
    }
    Ok(Datum::List(out.into()))
}

/// Replaces each cursor text, an argument or a field of it, by its values. A null
/// cursor is the first page: all its values are empty. None when the plan reads no
/// cursor.
///
/// # Errors
/// A cursor is neither null nor a cursor of its list.
pub fn apply(
    specs: &[CursorSpec],
    args: &[Datum],
    keys: Option<&Keys>,
    tenant: &Datum,
) -> Result<Option<Vec<Datum>>, Failure> {
    if specs.is_empty() {
        return Ok(None);
    }
    let mut out = args.to_vec();
    for spec in specs {
        let index = usize::from(spec.arg);
        if index >= out.len() {
            out.resize(index + 1, Datum::Null);
        }
        // As the cursor was written: a guess is plain without a key.
        let open = |text: &str| match spec.sealed.as_ref().filter(|hidden| hidden.route.is_none() || keys.is_some()) {
            None => values(text, &spec.kinds),
            // Only a sealed text opens: a plain one would let a client choose the values.
            Some(hidden) => {
                let all = decode(text).and_then(|all| keys?.open_cursor(hidden, tenant, all));
                listed(&all.ok_or_else(refused)?, &spec.kinds)
            }
        };
        read(&mut out[index], &spec.path, spec.kinds.len(), &open)?;
    }
    Ok(Some(out))
}

/// Reads the cursor at `path` inside `at`. A class that is None has none to read.
fn read(
    at: &mut Datum,
    path: &[u16],
    count: usize,
    open: &dyn Fn(&str) -> Result<Datum, Failure>,
) -> Result<(), Failure> {
    let Some((first, rest)) = path.split_first() else {
        *at = match at {
            Datum::Null => Datum::List(vec![Datum::Null; count].into()),
            Datum::Text(text) => open(text)?,
            _ => return Err(refused()),
        };
        return Ok(());
    };
    match at {
        Datum::Null => Ok(()),
        Datum::List(items) => {
            let mut own = items.to_vec();
            read(own.get_mut(usize::from(*first)).ok_or_else(refused)?, rest, count, open)?;
            *at = Datum::List(own.into());
            Ok(())
        }
        _ => Err(refused()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(json: &str) -> Result<Datum, Failure> {
        let mut text = Vec::new();
        encode_into(json.as_bytes(), &mut text);
        values(std::str::from_utf8(&text).expect("ascii"), &[Kind::Decimal])
    }

    #[test]
    fn a_day_that_no_month_has_is_no_time() {
        for good in ["2024-02-29T00:00:00+00:00", "2000-02-29T00:00:00+00:00", "2025-12-31T23:59:59+00:00"] {
            assert!(parse_time(good).is_some(), "{good}");
        }
        for made_up in ["2025-02-29T00:00:00+00:00", "1900-02-29T00:00:00+00:00", "2025-02-31T00:00:00+00:00", "2025-04-31T00:00:00+00:00"] {
            assert!(parse_time(made_up).is_none(), "{made_up}");
        }
    }

    #[test]
    fn bits_that_no_writer_leaves_are_refused() {
        // `[1]` is `WzFd`, and `[12]` is `WzEyXQ`: the last letter holds two bits only.
        assert_eq!(decode("WzEyXQ").as_deref(), Some(&b"[12]"[..]));
        for made_up in ["WzEyXR", "WzEyXQAAA", "W"] {
            assert!(decode(made_up).is_none(), "{made_up}");
        }
    }

    #[test]
    fn a_decimal_of_a_cursor_is_plain_digits_on_every_database() {
        for good in [r#"["1"]"#, r#"["-12.50"]"#, r#"["0.000001"]"#] {
            assert!(cursor(good).is_ok(), "{good}");
        }
        for made_up in [r#"["NaN"]"#, r#"["Infinity"]"#, r#"["1_0"]"#, r#"["1e3"]"#, r#"["0x10"]"#, r#"[" 1"]"#, r#"[""]"#] {
            assert!(cursor(made_up).is_err(), "{made_up}");
        }
    }
}
