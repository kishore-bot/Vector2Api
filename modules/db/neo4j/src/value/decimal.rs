//! Decimals as Neo4j keeps them: the canonical text (as 1.0.0 `codec._canonical`)
//! and a hidden sort key that orders as the number does (as `codec.sort_key`).
//! Both are exact. A value with more than 34 significant digits, or an exponent
//! beyond 999, has no sort key: it is refused, as in 1.0.0.

/// Significant digits that a sort key holds.
const SORT_DIGITS: usize = 34;
/// The largest exponent that a sort key holds.
const SORT_EXPONENT: i64 = 999;

/// Splits `[-]digits[.digits]`. Returns the sign, the whole part and the fraction.
fn split(text: &str) -> Option<(bool, &str, &str)> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let plain = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !plain(whole) || !plain(fraction) {
        return None;
    }
    Some((negative, whole, fraction))
}

/// The canonical text of a decimal: no leading zeros in the whole part, no
/// trailing zeros in the fraction, no sign on zero.
///
/// # Errors
/// The text is not a plain decimal.
pub fn canonical(text: &str) -> Result<String, String> {
    let (negative, whole, fraction) = split(text).ok_or_else(|| not_decimal(text))?;
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    if whole.is_empty() && fraction.is_empty() {
        return Ok("0".to_owned());
    }
    let mut out = String::with_capacity(text.len());
    if negative {
        out.push('-');
    }
    out.push_str(if whole.is_empty() { "0" } else { whole });
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    Ok(out)
}

/// The sort key: 39 characters that compare as the numbers do. A zero is `1` and
/// zeros; a positive number is `2`, its exponent and digits; a negative number is
/// `0`, the complement of its exponent and the complement of its digits.
///
/// # Errors
/// The text is not a decimal, or it is out of the range of a sort key.
pub fn sort_key(text: &str) -> Result<String, String> {
    let (negative, whole, fraction) = split(text).ok_or_else(|| not_decimal(text))?;
    let all: Vec<u8> = whole.bytes().chain(fraction.bytes()).collect();
    let Some(first) = all.iter().position(|&digit| digit != b'0') else {
        return Ok(format!("1{}", "0".repeat(4 + SORT_DIGITS)));
    };
    // The exponent of the first significant digit, as Python's `adjusted`.
    let adjusted = whole.len() as i64 - 1 - first as i64;
    let mut digits: Vec<u8> = all[first..].to_vec();
    while digits.last() == Some(&b'0') {
        digits.pop();
    }
    if digits.len() > SORT_DIGITS || adjusted.abs() > SORT_EXPONENT {
        return Err(format!(
            "a decimal sorts in Neo4j only with at most {SORT_DIGITS} significant digits \
             and an exponent from -{SORT_EXPONENT} to {SORT_EXPONENT}"
        ));
    }
    let mut body = String::with_capacity(SORT_DIGITS);
    for digit in &digits {
        body.push(char::from(*digit));
    }
    while body.len() < SORT_DIGITS {
        body.push('0');
    }
    if negative {
        let exponent = 9999 - (adjusted + 1000);
        let complement: String = body
            .chars()
            .map(|digit| char::from(b'9' - (digit as u8 - b'0')))
            .collect();
        Ok(format!("0{exponent:04}{complement}"))
    } else {
        Ok(format!("2{:04}{body}", adjusted + 1000))
    }
}

fn not_decimal(text: &str) -> String {
    format!("{text:?} is not a decimal number")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_drops_zeros_and_signs_of_zero() {
        assert_eq!(canonical("1.50").unwrap(), "1.5");
        assert_eq!(canonical("007").unwrap(), "7");
        assert_eq!(canonical("-0.0").unwrap(), "0");
        assert_eq!(canonical("0.005").unwrap(), "0.005");
        assert!(canonical("1e3").is_err());
    }

    #[test]
    fn sort_keys_follow_the_numbers() {
        let order = ["-100", "-1.5", "-0.5", "0", "0.5", "1", "9", "10", "10.5"];
        let keys: Vec<String> = order.iter().map(|text| sort_key(text).unwrap()).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
    }

    #[test]
    fn same_number_gives_same_key() {
        assert_eq!(sort_key("1.50").unwrap(), sort_key("1.5").unwrap());
        assert_eq!(sort_key("1.5").unwrap(), format!("2{:04}{:0<34}", 1000, "15"));
        assert_eq!(sort_key("0").unwrap(), format!("1{}", "0".repeat(38)));
    }

    #[test]
    fn too_many_digits_have_no_key() {
        assert!(sort_key(&format!("1.{}", "1".repeat(40))).is_err());
    }
}
