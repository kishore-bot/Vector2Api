//! RFC 3339 times, read and written as 2.0.0b2 did, byte for byte. `jiff` does the
//! calendar; its reader takes more forms and drops a leap second, so the text is
//! read here: four digits of year, `T`, `t` or a space, `Z` or `+hh:mm`.

use jiff::SignedDuration;
use jiff::civil::Date;

/// The calendar repeats every 400 years. Counting that far back keeps the day
/// after 31 December 9999 inside what `jiff` holds.
const CYCLE: i16 = 400;

/// The number of exactly these digits.
fn number(digits: &[u8]) -> Option<i16> {
    digits.iter().try_fold(0, |sum, byte| byte.is_ascii_digit().then(|| sum * 10 + i16::from(byte - b'0')))
}

/// A number of two digits that is at most `most`.
fn two(digits: &[u8], most: i16) -> Option<i8> {
    number(digits).filter(|value| *value <= most).and_then(|value| i8::try_from(value).ok())
}

/// The fraction of a second in nanoseconds, and what comes after it.
fn fraction(rest: &str) -> Option<(u32, &str)> {
    let Some(after) = rest.strip_prefix('.') else { return Some((0, rest)) };
    let count = after.bytes().take_while(u8::is_ascii_digit).count();
    let kept = format!("{:0<9}", &after[..count.min(9)]);
    (count > 0).then_some(())?;
    Some((kept.parse().ok()?, &after[count..]))
}

/// The seconds that a written offset is ahead of UTC.
fn offset(text: &str) -> Option<i64> {
    if matches!(text, "Z" | "z") {
        return Some(0);
    }
    let (sign, digits) = match text.chars().next()? {
        '+' => (1, &text[1..]),
        '-' => (-1, &text[1..]),
        '\u{2212}' => (-1, &text['\u{2212}'.len_utf8()..]),
        _ => return None,
    };
    let &[h1, h2, b':', m1, m2] = digits.as_bytes() else { return None };
    let minutes = i64::from(two(&[h1, h2], 23)?) * 60 + i64::from(two(&[m1, m2], 59)?);
    Some(sign * minutes * 60)
}

/// `given` in UTC, with `Z` and 0, 3, 6 or 9 digits of a second. `None`: not a time.
pub(crate) fn utc_text(given: &str) -> Option<String> {
    let head: &[u8; 19] = given.as_bytes().get(..19)?.try_into().ok()?;
    let &[y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2, b'T' | b't' | b' ', h1, h2, b':', n1, n2, b':', s1, s2] = head else {
        return None;
    };
    let year = number(&[y1, y2, y3, y4])?;
    let date = Date::new(year - CYCLE, two(&[m1, m2], 12)?, two(&[d1, d2], 31)?).ok()?;
    let second = two(&[s1, s2], 60)?;
    // A leap second is counted as second 59 and written as 60 again.
    let leap = i8::from(second == 60);
    let wall = date.at(two(&[h1, h2], 23)?, two(&[n1, n2], 59)?, second - leap, 0);
    let (nanos, rest) = fraction(given.get(19..)?)?;
    let time = wall.checked_sub(SignedDuration::from_secs(offset(rest)?)).ok()?;
    let year = time.year() + CYCLE;
    let year = match year {
        0..=9999 => format!("{year:04}"),
        10_000.. => format!("+{year}"),
        _ => format!("-{:04}", year.unsigned_abs()),
    };
    let part = match nanos {
        0 => String::new(),
        _ if nanos % 1_000_000 == 0 => format!(".{:03}", nanos / 1_000_000),
        _ if nanos % 1_000 == 0 => format!(".{:06}", nanos / 1_000),
        _ => format!(".{nanos:09}"),
    };
    let (month, day, hour, minute) = (time.month(), time.day(), time.hour(), time.minute());
    let second = time.second() + leap;
    Some(format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{part}Z"))
}
