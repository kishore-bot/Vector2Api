//! Decimals: MongoDB keeps `Decimal128` (34 digits), canonical as 1.0.0 wrote it
//! (no zeros at the end). Rows that 0.2.0 wrote hold text, such as `"12.50"`.

use std::str::FromStr;

use mongodb::bson::{Bson, Decimal128, Regex, raw::CString};
use v2_db::driver::Fault;

/// The most digits of a `Decimal128`.
const DIGITS: usize = 34;
/// The largest exponent we expand; `Decimal128` goes to 6144.
const FAR: i64 = 7000;

/// `[+-]digits[.digits][e[+-]digits]` as plain digits: the sign, the whole part
/// and the fraction. The zeros at the end of the fraction are kept.
fn expand(text: &str) -> Option<(bool, String, String)> {
    let (negative, body) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (number, exponent) = match body.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, exponent.parse::<i64>().ok()?),
        None => (body, 0),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits(whole) || !digits(fraction) || exponent.abs() > FAR {
        return None;
    }
    let all = format!("{whole}{fraction}");
    let point = whole.len() as i64 + exponent;
    let (whole, fraction) = if point <= 0 {
        ("0".to_owned(), format!("{}{all}", "0".repeat(usize::try_from(-point).ok()?)))
    } else {
        let point = usize::try_from(point).ok()?;
        if point >= all.len() {
            (format!("{all}{}", "0".repeat(point - all.len())), String::new())
        } else {
            (all[..point].to_owned(), all[point..].to_owned())
        }
    };
    let trimmed = whole.trim_start_matches('0');
    let whole = if trimmed.is_empty() { "0".to_owned() } else { trimmed.to_owned() };
    Some((negative, whole, fraction))
}

fn join(negative: bool, whole: &str, fraction: &str) -> String {
    let zero = whole == "0" && fraction.bytes().all(|byte| byte == b'0');
    let sign = if negative && !zero { "-" } else { "" };
    if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

fn bad() -> Fault {
    Fault::Form("a decimal must be a finite number".into())
}

/// No exponent and no zeros at the end: equal numbers give equal text.
fn canonical(text: &str) -> Option<(bool, String, String)> {
    let (negative, whole, fraction) = expand(text)?;
    let fraction = fraction.trim_end_matches('0').to_owned();
    Some((negative, whole, fraction))
}

/// The value as MongoDB stores it.
pub(crate) fn to_bson(text: &str) -> Result<Decimal128, Fault> {
    let (negative, whole, fraction) = canonical(text).ok_or_else(bad)?;
    let count = format!("{whole}{fraction}").trim_start_matches('0').len();
    if count > DIGITS {
        return Err(Fault::Form("a decimal may have at most 34 digits in MongoDB".into()));
    }
    Decimal128::from_str(&join(negative, &whole, &fraction))
        .map_err(|_| Fault::Form("this decimal is out of range for MongoDB".into()))
}

/// A stored `Decimal128` as plain digits, never with an exponent.
pub(crate) fn plain(value: &Decimal128) -> Result<String, Fault> {
    let (negative, whole, fraction) = expand(&value.to_string()).ok_or_else(bad)?;
    Ok(join(negative, &whole, &fraction))
}

/// What "equals this decimal" matches: the `Decimal128` of new rows, and the
/// text of 0.2.0 rows as a pattern. Ranges match `Decimal128` only, as 1.0.0.
pub(crate) fn forms(text: &str) -> Result<[Bson; 2], Fault> {
    let stored = to_bson(text)?;
    let (negative, whole, fraction) = canonical(text).ok_or_else(bad)?;
    let sign = if negative && !(whole == "0" && fraction.is_empty()) { "-" } else { "" };
    let body = if fraction.is_empty() {
        format!("{whole}(\\.0*)?")
    } else {
        format!("{whole}\\.{fraction}0*")
    };
    let pattern = CString::try_from(format!("^{sign}{body}$")).map_err(|_| bad())?;
    let options = CString::try_from("").map_err(|_| bad())?;
    Ok([Bson::Decimal128(stored), Bson::RegularExpression(Regex { pattern, options })])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exponent_becomes_plain_digits() {
        assert_eq!(expand("1E+2").map(|(n, w, f)| join(n, &w, &f)).as_deref(), Some("100"));
        assert_eq!(expand("-1.5E-7").map(|(n, w, f)| join(n, &w, &f)).as_deref(), Some("-0.00000015"));
        assert_eq!(expand("12.50").map(|(n, w, f)| join(n, &w, &f)).as_deref(), Some("12.50"));
    }

    #[test]
    fn canonical_drops_zeros_at_the_end_and_the_sign_of_zero() {
        let text = |t| canonical(t).map(|(n, w, f)| join(n, &w, &f));
        assert_eq!(text("012.500").as_deref(), Some("12.5"));
        assert_eq!(text("-0.00").as_deref(), Some("0"));
        assert_eq!(text("abc"), None);
    }

    #[test]
    fn more_than_34_digits_are_refused() {
        assert!(to_bson(&"9".repeat(34)).is_ok());
        assert!(to_bson(&"9".repeat(35)).is_err());
    }
}
