//! Decimals as SQLite keeps them: canonical text (`12.5`, `100`, `0`), as 1.0.0
//! `codec.py` writes them. Sorting uses `sort_key`, a fixed-width text whose order is
//! the order of the numbers, and sums are exact (no float).

use std::cmp::Ordering;

use v2_db::datum::Datum;
use v2_db::driver::Fault;

/// A decimal split into its sign, whole part and fraction. Neither part keeps a
/// zero at its outer end: `007.50` is `7` and `5`.
struct Parts<'a> {
    negative: bool,
    whole: &'a str,
    fraction: &'a str,
}

fn parse(text: &str) -> Option<Parts<'_>> {
    let (negative, body) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let digits = |part: &str| part.bytes().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits(whole) || !digits(fraction) {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let fraction = fraction.trim_end_matches('0');
    let zero = whole.is_empty() && fraction.is_empty();
    Some(Parts { negative: negative && !zero, whole, fraction })
}

fn render(negative: bool, whole: &str, fraction: &str) -> String {
    let mut out = String::with_capacity(whole.len() + fraction.len() + 2);
    if negative {
        out.push('-');
    }
    out.push_str(if whole.is_empty() { "0" } else { whole });
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

/// The stored text of a decimal: no zeros at the end of the fraction, no sign on zero.
///
/// # Errors
/// The text is not a plain decimal.
pub fn canonical(text: &str) -> Result<String, Fault> {
    let parts = parse(text).ok_or_else(|| Fault::Form("a decimal must be digits with an optional point".into()))?;
    Ok(render(parts.negative, parts.whole, parts.fraction))
}

/// Digits of the first part of a sort key, which every key has.
const FIRST: usize = 34;
/// The most digits of a decimal here: what a request may hold.
const MOST: usize = 40;

/// The stored text of a decimal that can also be sorted. Only such a one is stored: a
/// single other one would break every later query that sorts the column.
///
/// # Errors
/// The text is not a plain decimal, or it is too long.
pub fn stored(text: &str) -> Result<String, Fault> {
    let text = canonical(text)?;
    sort_key(&text).map_err(Fault::Form)?;
    Ok(text)
}

/// A text that sorts as the number does: one sign character, a 4-digit exponent
/// and 34 digits, 39 characters (`vector2_sort` in 1.0.0). A number with more digits
/// has them behind that, so the keys that an index holds already stay right.
///
/// # Errors
/// More than 40 significant digits, or an exponent beyond 999. The text says so.
pub fn sort_key(text: &str) -> Result<String, String> {
    let parts = parse(text).ok_or_else(|| "a decimal must be digits with an optional point".to_owned())?;
    if parts.whole.is_empty() && parts.fraction.is_empty() {
        return Ok(format!("1{}", "0".repeat(38)));
    }
    let adjusted: i64 = if parts.whole.is_empty() {
        -i64::try_from(parts.fraction.bytes().take_while(|c| *c == b'0').count()).unwrap_or(i64::MAX) - 1
    } else {
        i64::try_from(parts.whole.len()).unwrap_or(i64::MAX) - 1
    };
    let significant = format!("{}{}", parts.whole, parts.fraction);
    let body = significant.trim_start_matches('0').trim_end_matches('0');
    if body.len() > MOST || adjusted.abs() > 999 {
        return Err("a decimal on SQLite has at most 40 significant digits and an exponent from -999 to 999".into());
    }
    let (first, more) = body.split_at(body.len().min(FIRST));
    let exponent = adjusted + 1000;
    // A longer text comes after its own beginning, as the larger number does.
    if !parts.negative {
        return Ok(format!("2{exponent:04}{first:0<FIRST$}{more}"));
    }
    let turned = |digits: &str| digits.bytes().map(|c| char::from(b'9' - (c - b'0'))).collect::<String>();
    let mut key = format!("{:04}{}", 9999 - exponent, turned(&format!("{first:0<FIRST$}")));
    if !more.is_empty() {
        // Below zero the longer one is the smaller one: it goes after the next smaller
        // key of 34 digits, which is this one less one.
        key = less_one(&key);
        key.push_str(&turned(&format!("{more:0<width$}", width = MOST - FIRST)));
    }
    Ok(format!("0{key}"))
}

/// A row of digits as a number, less one. It is never all zeros here: the exponent is not.
fn less_one(digits: &str) -> String {
    let end = digits.trim_end_matches('0');
    let Some(last) = end.bytes().next_back() else { return digits.to_owned() };
    let zeros = digits.len() - end.len();
    format!("{}{}{}", &end[..end.len() - 1], char::from(last - 1), "9".repeat(zeros))
}

/// Orders two stored decimals exactly.
///
/// # Errors
/// One of them is not a decimal.
pub fn compare(left: &str, right: &str) -> Result<Ordering, Fault> {
    v2_db::decimal::order(&Datum::Text(left.into()), &Datum::Text(right.into()))
}

/// An exact sum of decimals. Digits are kept least significant first, with the
/// number of digits after the point in `scale`.
#[derive(Debug, Default, Clone)]
pub struct Exact {
    negative: bool,
    digits: Vec<u8>,
    scale: usize,
}

impl Exact {
    /// Adds one stored decimal.
    ///
    /// # Errors
    /// The text is not a decimal.
    pub fn add(&mut self, text: &str) -> Result<(), Fault> {
        let parts = parse(text).ok_or_else(|| Fault::Form("a decimal must be digits with an optional point".into()))?;
        let mut other: Vec<u8> = parts.fraction.bytes().rev().chain(parts.whole.bytes().rev()).map(|c| c - b'0').collect();
        let scale = self.scale.max(parts.fraction.len());
        shift(&mut other, scale - parts.fraction.len());
        shift(&mut self.digits, scale - self.scale);
        self.scale = scale;
        if self.negative == parts.negative {
            add_into(&mut self.digits, &other);
        } else if cmp_digits(&self.digits, &other) == Ordering::Less {
            let rest = sub_digits(&other, &self.digits);
            self.digits = rest;
            self.negative = parts.negative;
        } else {
            sub_into(&mut self.digits, &other);
        }
        trim(&mut self.digits);
        if self.digits.is_empty() {
            self.negative = false;
        }
        Ok(())
    }

    /// The stored text of the sum.
    #[must_use]
    pub fn text(&self) -> String {
        let mut all: Vec<u8> = self.digits.iter().rev().map(|d| d + b'0').collect();
        if all.is_empty() {
            all.push(b'0');
        }
        while all.len() <= self.scale {
            all.insert(0, b'0');
        }
        let cut = all.len() - self.scale;
        let whole = String::from_utf8_lossy(&all[..cut]).into_owned();
        let fraction = String::from_utf8_lossy(&all[cut..]).trim_end_matches('0').to_owned();
        render(self.negative, whole.trim_start_matches('0'), &fraction)
    }
}

/// The average: this sum divided by `count`, with 34 significant digits, rounded
/// half to even. The same rule as 1.0.0 (`Context(prec=34)`). An exact quotient
/// gets no more digits than it needs.
#[must_use]
pub fn average(sum: &Exact, count: u64) -> String {
    if sum.digits.is_empty() || count == 0 {
        return "0".into();
    }
    let numerator: Vec<u8> = sum.digits.iter().rev().copied().collect();
    let divisor = u128::from(count);
    let mut quotient: Vec<u8> = Vec::new();
    let mut remainder: u128 = 0;
    let mut index = 0_usize;
    let mut shift = 0_i64;
    loop {
        if index >= numerator.len() {
            if remainder == 0 || significant(&quotient) >= 35 {
                break;
            }
            shift += 1;
        }
        let next = u128::from(numerator.get(index).copied().unwrap_or(0));
        index += 1;
        let current = remainder * 10 + next;
        quotient.push(u8::try_from(current / divisor).unwrap_or(9));
        remainder = current % divisor;
    }
    let start = quotient.iter().position(|digit| *digit != 0).unwrap_or(quotient.len());
    let mut kept: Vec<u8> = quotient[start..].to_vec();
    let mut exponent = -(i64::try_from(sum.scale).unwrap_or(i64::MAX) + shift);
    if kept.len() > 34 {
        let half = kept[34];
        let more = remainder != 0 || kept[35..].iter().any(|digit| *digit != 0);
        let odd = kept[33] % 2 == 1;
        kept.truncate(34);
        if half > 5 || (half == 5 && (more || odd)) {
            let mut carry = true;
            for digit in kept.iter_mut().rev() {
                if !carry {
                    break;
                }
                if *digit == 9 {
                    *digit = 0;
                } else {
                    *digit += 1;
                    carry = false;
                }
            }
            if carry {
                kept.insert(0, 1);
                kept.truncate(34);
                exponent += 1;
            }
        }
    }
    let text: String = kept.iter().map(|digit| char::from(b'0' + digit)).collect();
    let (whole, fraction) = if exponent >= 0 {
        (format!("{text}{}", "0".repeat(usize::try_from(exponent).unwrap_or(0))), String::new())
    } else {
        let point = i64::try_from(text.len()).unwrap_or(0) + exponent;
        match usize::try_from(point) {
            Ok(cut) if cut > 0 => (text[..cut].to_owned(), text[cut..].to_owned()),
            _ => (String::new(), format!("{}{text}", "0".repeat(usize::try_from(-point).unwrap_or(0)))),
        }
    };
    render(sum.negative, whole.trim_start_matches('0'), fraction.trim_end_matches('0'))
}

/// How many digits a quotient has from its first non-zero digit.
fn significant(digits: &[u8]) -> usize {
    digits.len() - digits.iter().take_while(|digit| **digit == 0).count()
}

/// Multiplies by 10^by: zeros at the least significant end.
fn shift(digits: &mut Vec<u8>, by: usize) {
    if by > 0 && !digits.is_empty() {
        digits.splice(0..0, std::iter::repeat_n(0, by));
    }
}

fn trim(digits: &mut Vec<u8>) {
    while digits.last() == Some(&0) {
        digits.pop();
    }
}

fn cmp_digits(a: &[u8], b: &[u8]) -> Ordering {
    let (mut a, mut b) = (a, b);
    while a.last() == Some(&0) {
        a = &a[..a.len() - 1];
    }
    while b.last() == Some(&0) {
        b = &b[..b.len() - 1];
    }
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

fn add_into(a: &mut Vec<u8>, b: &[u8]) {
    let mut carry = 0_u8;
    for i in 0..a.len().max(b.len()) {
        if i == a.len() {
            a.push(0);
        }
        let sum = a[i] + b.get(i).copied().unwrap_or(0) + carry;
        a[i] = sum % 10;
        carry = sum / 10;
    }
    if carry > 0 {
        a.push(carry);
    }
}

/// `a -= b`, where `a >= b`.
fn sub_into(a: &mut Vec<u8>, b: &[u8]) {
    let mut borrow = 0_u8;
    for (index, digit) in a.iter_mut().enumerate() {
        let take = b.get(index).copied().unwrap_or(0) + borrow;
        if *digit >= take {
            *digit -= take;
            borrow = 0;
        } else {
            *digit = *digit + 10 - take;
            borrow = 1;
        }
    }
    trim(a);
}

fn sub_digits(a: &[u8], b: &[u8]) -> Vec<u8> {
    let mut out = a.to_vec();
    sub_into(&mut out, b);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_drops_zeros_at_the_end_and_the_sign_of_zero() {
        assert_eq!(canonical("1.50").unwrap(), "1.5");
        assert_eq!(canonical("100").unwrap(), "100");
        assert_eq!(canonical("-0.0").unwrap(), "0");
        assert_eq!(canonical("007.5").unwrap(), "7.5");
        assert!(canonical("1e5").is_err());
    }

    #[test]
    fn sort_keys_follow_the_numbers() {
        let ten = sort_key("10").unwrap();
        let nine = sort_key("9.5").unwrap();
        let minus = sort_key("-3").unwrap();
        assert!(ten > nine);
        assert!(minus < sort_key("0").unwrap());
        assert_eq!(sort_key("1").unwrap().len(), 39);
        let expected = format!("209985{}", "0".repeat(33));
        assert_eq!(sort_key("0.05").unwrap(), expected);
    }

    /// The keys of today, so that an index that an older release made stays right.
    #[test]
    fn a_key_of_at_most_34_digits_is_as_it_was() {
        let key = |text: &str| sort_key(text).unwrap();
        assert_eq!(key("12.5"), format!("21001125{}", "0".repeat(31)));
        assert_eq!(key("-12.5"), format!("08998874{}", "9".repeat(31)));
        assert_eq!(key(&"9".repeat(34)), format!("21033{}", "9".repeat(34)));
        assert_eq!(key(&format!("-{}", "9".repeat(34))), format!("08966{}", "0".repeat(34)));
    }

    /// Every decimal that a request may hold can be sorted, and in the right order,
    /// also beside others that begin with the same 34 digits.
    #[test]
    fn long_decimals_sort_as_their_numbers() {
        let mut seed = 7u64;
        let mut next = |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % below
        };
        let mut all: Vec<String> = Vec::new();
        for start in ["9".repeat(34), "1".repeat(34), format!("1{}", "0".repeat(33)), format!("8{}", "9".repeat(33))] {
            for end in ["", "0", "1", "5", "9", "09", "50", "000001", "999999", "499999", "9000", "090909"] {
                all.push(format!("{start}{end}"));
            }
        }
        for _ in 0..200 {
            let long = usize::try_from(next(40)).unwrap() + 1;
            all.push((0..long).map(|_| char::from(b'0' + u8::try_from(next(10)).unwrap())).collect());
        }
        let mut numbers = Vec::new();
        for digits in &all {
            let point = usize::try_from(next(digits.len() as u64 + 1)).unwrap();
            for text in [digits.clone(), format!("{}.{}", &digits[..point], &digits[point..]), format!("0.{digits}")] {
                numbers.extend([format!("-{text}"), text]);
            }
        }
        let keys: Vec<String> = numbers.iter().map(|text| sort_key(text).expect(text)).collect();
        for (left, a) in numbers.iter().zip(&keys) {
            for (right, b) in numbers.iter().zip(&keys) {
                assert_eq!(a.as_bytes().cmp(b.as_bytes()), compare(left, right).unwrap(), "{left} and {right}");
            }
        }
    }

    #[test]
    fn a_sort_key_refuses_too_many_digits() {
        assert!(sort_key(&"1".repeat(41)).is_err());
        assert!(sort_key(&format!("1{}", "0".repeat(40))).is_ok());
    }

    #[test]
    fn sums_are_exact() {
        let mut sum = Exact::default();
        for text in ["0.1", "0.2", "-0.3", "1000000000000000000000000000000.25"] {
            sum.add(text).unwrap();
        }
        assert_eq!(sum.text(), "1000000000000000000000000000000.25");
        let mut zero = Exact::default();
        zero.add("0.5").unwrap();
        zero.add("-0.5").unwrap();
        assert_eq!(zero.text(), "0");
    }

    #[test]
    fn compare_is_exact() {
        assert_eq!(compare("10", "9.5").unwrap(), Ordering::Greater);
        assert_eq!(compare("1.0", "1").unwrap(), Ordering::Equal);
    }
}
