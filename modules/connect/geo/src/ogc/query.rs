//! The query of an OGC request (part 1). A parameter that the request does not
//! take, a second one of a name and a wrong value are all 400.

use percent_encoding::percent_decode_str;

use crate::sql::Bounds;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Params(Vec<(String, String)>);

impl Params {
    /// The pairs of `query`, whose names must be among `known`.
    pub(crate) fn read(query: &str, known: &[&str]) -> Result<Self, String> {
        let decode = |text: &str| {
            percent_decode_str(text).decode_utf8().map(String::from).map_err(|_| "the query is not UTF-8".to_owned())
        };
        let mut made: Vec<(String, String)> = Vec::new();
        for part in query.split('&').filter(|part| !part.is_empty()) {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            let (name, value) = (decode(name)?, decode(value)?);
            if !known.contains(&name.as_str()) {
                return Err(format!("this request takes no parameter {name:?}; it takes {}", known.join(", ")));
            }
            if made.iter().any(|(other, _)| *other == name) {
                return Err(format!("the parameter {name} is there twice"));
            }
            made.push((name, value));
        }
        Ok(Self(made))
    }

    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    /// The query again, for the link of a page to itself and, with `after`, to
    /// the next one. "" when there is none.
    pub(crate) fn again(&self, after: Option<&str>) -> String {
        let encode = |text: &str| percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC).to_string();
        let parts: Vec<String> = self
            .0
            .iter()
            .filter(|(name, _)| after.is_none() || name != "after")
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .chain(after.map(|after| ("after", after)))
            .map(|(name, value)| format!("{name}={}", encode(value)))
            .collect();
        if parts.is_empty() { String::new() } else { format!("?{}", parts.join("&")) }
    }
}

/// `limit`: at least 1; one over the most is lowered to it, not refused.
pub(crate) fn limit(text: Option<&str>, page: i64, most: i64) -> Result<i64, String> {
    let Some(text) = text else { return Ok(page) };
    let wrong = || "limit must be a whole number, at least 1".to_owned();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(wrong());
    }
    // Only digits: a number too large for i64 is over the most too.
    match text.parse::<i64>().unwrap_or(i64::MAX) {
        0 => Err(wrong()),
        limit => Ok(limit.min(most)),
    }
}

/// `bbox` of 4 numbers, or of 6 with heights, which are not filtered. The box
/// may be at most `span` degrees wide and high. Gives the statement and its
/// west, south, east and north.
pub(crate) fn bbox(text: Option<&str>, span: f64) -> Result<(Bounds, Vec<f64>), String> {
    let Some(text) = text else { return Ok((Bounds::All, Vec::new())) };
    let wrong = || "bbox is minLon,minLat,maxLon,maxLat in WGS 84".to_owned();
    let numbers = text
        .split(',')
        .take(7)
        .map(|part| part.parse::<f64>().ok().filter(|number| number.is_finite()).ok_or_else(wrong))
        .collect::<Result<Vec<_>, _>>()?;
    let [west, south, east, north] = match numbers[..] {
        [west, south, east, north] => [west, south, east, north],
        [west, south, low, east, north, high] if low <= high => [west, south, east, north],
        _ => return Err(wrong()),
    };
    let longitude = -180.0..=180.0;
    if !longitude.contains(&west) || !longitude.contains(&east) || south < -90.0 || north > 90.0 || south > north {
        return Err(wrong());
    }
    let (bounds, width) = if west <= east { (Bounds::One, east - west) } else { (Bounds::Across, 360.0 - (west - east)) };
    if width > span || north - south > span {
        return Err(format!("bbox may be at most {span} degrees wide and high"));
    }
    Ok((bounds, vec![west, south, east, north]))
}

/// Whether `text` is an RFC 3339 date-time of a day that exists.
fn moment(text: &str) -> bool {
    let bytes = text.as_bytes();
    let number = |from: usize, to: usize| {
        let part = bytes.get(from..to)?;
        part.iter().try_fold(0_u32, |all, byte| byte.is_ascii_digit().then(|| all * 10 + u32::from(byte - b'0')))
    };
    let is = |at: usize, wanted: &[u8]| bytes.get(at).is_some_and(|byte| wanted.contains(byte));
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) =
        (number(0, 4), number(5, 7), number(8, 10), number(11, 13), number(14, 16), number(17, 19))
    else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u32::from(leap),
        _ => 0,
    };
    if year == 0 || day == 0 || day > days || hour > 23 || minute > 59 || second > 60 {
        return false;
    }
    if !(is(4, b"-") && is(7, b"-") && is(10, b"Tt") && is(13, b":") && is(16, b":")) {
        return false;
    }
    let mut at = 19;
    if is(at, b".") {
        let digits = bytes[at + 1..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        at += 1 + digits;
    }
    if is(at, b"Zz") {
        return bytes.len() == at + 1;
    }
    is(at, b"+-")
        && is(at + 3, b":")
        && bytes.len() == at + 6
        && number(at + 1, at + 3).is_some_and(|hours| hours <= 14)
        && number(at + 4, at + 6).is_some_and(|minutes| minutes <= 59)
}

/// The two ends of `datetime`: a moment, or `from/to` where one end may be `..`
/// or empty.
pub(crate) fn datetime(text: Option<&str>) -> Result<[Option<String>; 2], String> {
    let Some(text) = text else { return Ok([None, None]) };
    let wrong = || "datetime is an RFC 3339 time, or two with / between them; one of the two may be ..".to_owned();
    let end = |part: &str| match part {
        "" | ".." => Ok(None),
        part if moment(part) => Ok(Some(part.to_owned())),
        _ => Err(wrong()),
    };
    match text.split_once('/') {
        None if moment(text) => Ok([Some(text.to_owned()), Some(text.to_owned())]),
        None => Err(wrong()),
        Some((from, to)) => match [end(from)?, end(to)?] {
            [None, None] => Err(wrong()),
            ends => Ok(ends),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_double_parameters_are_refused() {
        assert!(Params::read("limit=1&x=2", &["limit"]).is_err());
        assert!(Params::read("limit=1&limit=2", &["limit"]).is_err());
        let params = Params::read("datetime=2020-01-01T00:00:00%2B01:00&after=1", &["datetime", "after"]).unwrap();
        assert_eq!(params.get("datetime"), Some("2020-01-01T00:00:00+01:00"));
        assert!(params.again(Some("a&b")).ends_with("&after=a%26b"));
        assert!(params.again(None).ends_with("&after=1"));
        assert_eq!(Params::default().again(None), "");
    }

    #[test]
    fn a_limit_over_the_most_is_lowered() {
        assert_eq!(limit(None, 10, 100), Ok(10));
        assert_eq!(limit(Some("5000"), 10, 100), Ok(100));
        assert_eq!(limit(Some("99999999999999999999999"), 10, 100), Ok(100));
        for wrong in ["0", "-1", "1.5", "", "1;DROP TABLE parks", "1 OR 1=1"] {
            assert!(limit(Some(wrong), 10, 100).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_wrong_or_too_large_box_is_refused() {
        assert_eq!(bbox(Some("1,2,3,4"), 360.0).unwrap(), (Bounds::One, vec![1.0, 2.0, 3.0, 4.0]));
        assert_eq!(bbox(Some("1,2,0,3,4,9"), 360.0).unwrap().1, vec![1.0, 2.0, 3.0, 4.0]);
        assert_eq!(bbox(Some("170,0,-170,1"), 20.0).unwrap().0, Bounds::Across);
        for wrong in ["", "1,2,3", "1,4,3,2", "1,2,3,nan", "-181,0,0,0", "0,0,0,91", "1,2,3,4) OR (1=1", "0,0,21,1"] {
            assert!(bbox(Some(wrong), 20.0).is_err(), "{wrong}");
        }
    }

    #[test]
    fn times_are_rfc_3339() {
        assert!(datetime(Some("2024-02-29T10:00:00Z")).is_ok());
        assert!(datetime(Some("../2024-01-01T00:00:00.5+01:00")).is_ok());
        for wrong in ["2023-02-29T10:00:00Z", "2024-01-01", "now", "../..", "2024-01-01T00:00:00Z' OR '1'='1", "2024-01-01T00:00:00"] {
            assert!(datetime(Some(wrong)).is_err(), "{wrong}");
        }
    }
}
