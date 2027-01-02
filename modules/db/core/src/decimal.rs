//! Exact order of decimals, by their digits and their place of the point. Nothing
//! goes through a float, so `1.0` equals `1` and `10` is more than `9.5`.

use std::cmp::Ordering;

use crate::datum::Datum;
use crate::driver::Fault;

/// A decimal in a fixed form: no leading zeros in the whole part, no trailing
/// zeros in the fraction, and no minus sign on zero.
#[derive(Debug, PartialEq, Eq)]
struct Parts {
    negative: bool,
    whole: String,
    fraction: String,
}

/// Reads `[+|-]digits[.digits]`. Anything else is not a decimal.
fn parse(text: &str) -> Option<Parts> {
    let (negative, body) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (whole, fraction) = match body.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (body, ""),
    };
    let digits_only = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits_only(whole) || !digits_only(fraction) {
        return None;
    }
    let whole = whole.trim_start_matches('0').to_owned();
    let fraction = fraction.trim_end_matches('0').to_owned();
    let zero = whole.is_empty() && fraction.is_empty();
    Some(Parts {
        negative: negative && !zero,
        whole,
        fraction,
    })
}

/// Whether the text is `[+|-]digits[.digits]`.
pub(crate) fn is_plain(text: &str) -> bool {
    parse(text).is_some()
}

/// The text of a value that a decimal can hold: a text, or a whole number.
fn text_of(value: &Datum) -> Option<String> {
    match value {
        Datum::Text(text) => Some(text.to_string()),
        Datum::Int(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Orders two decimals exactly.
///
/// # Errors
/// A side is not a decimal: a fault, because the database sent a bad value.
pub fn order(a: &Datum, b: &Datum) -> Result<Ordering, Fault> {
    let not_a_decimal = || Fault::Form("a decimal value is not a number".into());
    let x = text_of(a).as_deref().and_then(parse).ok_or_else(not_a_decimal)?;
    let y = text_of(b).as_deref().and_then(parse).ok_or_else(not_a_decimal)?;
    Ok(match (x.negative, y.negative) {
        (false, true) => Ordering::Greater,
        (true, false) => Ordering::Less,
        (negative, _) => {
            let magnitude = x
                .whole
                .len()
                .cmp(&y.whole.len())
                .then_with(|| x.whole.cmp(&y.whole))
                .then_with(|| x.fraction.cmp(&y.fraction));
            if negative { magnitude.reverse() } else { magnitude }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_point_zero_is_one() {
        let a = Datum::Text("1.0".into());
        let b = Datum::Text("1".into());
        assert_eq!(order(&a, &b).ok(), Some(Ordering::Equal));
    }

    #[test]
    fn ten_is_more_than_nine_point_five() {
        let a = Datum::Text("10".into());
        let b = Datum::Text("9.5".into());
        assert_eq!(order(&a, &b).ok(), Some(Ordering::Greater));
    }
}
