//! The spelling of numbers, dates, times, UUIDs and decimals in text.

/// Only the canonical spelling: no plus sign, leading zero or `-0`.
pub(crate) fn parse_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = match digits.as_bytes() {
        [] => false,
        [b'0'] => digits.len() == text.len(),
        [b'0', ..] => false,
        rest => rest.iter().all(u8::is_ascii_digit),
    };
    if canonical { text.parse().ok() } else { None }
}

/// The number written by exactly these digits.
fn number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |n, b| {
        b.is_ascii_digit().then(|| n * 10 + u32::from(b - b'0'))
    })
}

pub(crate) fn is_date(text: &[u8]) -> bool {
    let &[y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2] = text else {
        return false;
    };
    let (Some(year), Some(month), Some(day)) = (
        number(&[y1, y2, y3, y4]),
        number(&[m1, m2]),
        number(&[d1, d2]),
    ) else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1 && (1..=days).contains(&day)
}

pub(crate) fn is_date_time(text: &[u8]) -> bool {
    let Some((date, rest)) = text.split_at_checked(10) else {
        return false;
    };
    let &[b'T', h1, h2, b':', m1, m2, b':', s1, s2, ref rest @ ..] = rest else {
        return false;
    };
    // Leap seconds are refused, because Python cannot hold them.
    let below = |pair: [u8; 2], limit| number(&pair).is_some_and(|n| n < limit);
    let offset = match rest {
        [b'.', rest @ ..] => {
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if !(1..=6).contains(&digits) {
                return false;
            }
            &rest[digits..]
        }
        rest => rest,
    };
    let offset_fits = match *offset {
        [b'Z'] => true,
        [b'+' | b'-', h1, h2, b':', m1, m2] => below([h1, h2], 24) && below([m1, m2], 60),
        _ => false,
    };
    is_date(date)
        && below([h1, h2], 24)
        && below([m1, m2], 60)
        && below([s1, s2], 60)
        && offset_fits
}

/// A checked time as microseconds since 1970, UTC. `None` for any other text.
#[must_use]
pub fn micros(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if !is_date_time(bytes) {
        return None;
    }
    let part = |from: usize, to: usize| number(&bytes[from..to]).map(i64::from);
    let days = days_since_1970(part(0, 4)?, part(5, 7)?, part(8, 10)?);
    let mut seconds = days * 86_400 + part(11, 13)? * 3600 + part(14, 16)? * 60 + part(17, 19)?;
    let mut rest = &bytes[19..];
    let mut micros = 0;
    if let [b'.', digits @ ..] = rest {
        let count = digits.iter().take_while(|b| b.is_ascii_digit()).count();
        micros = (0..6).fold(0, |all, at| {
            all * 10 + digits[..count].get(at).map_or(0, |b| i64::from(b - b'0'))
        });
        rest = &digits[count..];
    }
    if let &[sign, h1, h2, _, m1, m2] = rest {
        let offset = i64::from(number(&[h1, h2])?) * 3600 + i64::from(number(&[m1, m2])?) * 60;
        seconds -= if sign == b'-' { -offset } else { offset };
    }
    Some(seconds * 1_000_000 + micros)
}

/// Days from 1 January 1970 in the calendar of Python's `date`.
fn days_since_1970(year: i64, month: i64, day: i64) -> i64 {
    // Years start in March here, so a leap day is the last day of its year.
    let year = if month <= 2 { year - 1 } else { year };
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + of_year - 719_468
}

pub(crate) fn is_uuid(text: &[u8]) -> bool {
    text.len() == 36
        && text.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

pub(crate) fn is_decimal(text: &[u8]) -> bool {
    let text = text.strip_prefix(b"-").unwrap_or(text);
    let mut parts = text.splitn(2, |b| *b == b'.');
    let whole = parts.next().unwrap_or_default();
    let digits = |part: &[u8]| !part.is_empty() && part.iter().all(u8::is_ascii_digit);
    text.len() <= 40
        && digits(whole)
        && (whole.len() == 1 || whole[0] != b'0')
        && parts.next().is_none_or(digits)
}

#[cfg(test)]
mod tests {
    use super::micros;

    #[test]
    fn a_time_is_its_moment_in_utc() {
        // Compared with Python: (datetime.fromisoformat(text) - epoch) // microsecond
        for (text, wanted) in [
            ("1970-01-01T00:00:00Z", 0),
            ("1969-12-31T23:59:59.999999Z", -1),
            ("1970-01-01T05:30:00+05:30", 0),
            ("1969-12-31T19:00:00-05:00", 0),
            ("2000-02-29T00:00:00.5Z", 951_782_400_500_000),
            ("2026-12-26T10:00:00Z", 1_798_279_200_000_000),
            ("0001-01-01T00:00:00Z", -62_135_596_800_000_000),
            ("9999-12-31T23:59:59.999999Z", 253_402_300_799_999_999),
        ] {
            assert_eq!(micros(text), Some(wanted), "{text}");
        }
        assert_eq!(micros("2026-02-30T10:00:00Z"), None);
        assert_eq!(micros("2026-12-26T10:00:00"), None);
    }
}
