//! `@versioned`: the `Deprecation` and `Sunset` headers of an old API version, and
//! the 410 once it is retired. Days count from 1 January 1970, at midnight UTC.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::{HeaderName, HeaderValue, StatusCode};
use v2_core::Response;
use v2_core::error::error_response;

const DAY: i64 = 86_400;
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Made once at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Version {
    /// `@<unix time>` (RFC 9745).
    deprecation: Option<HeaderValue>,
    /// An HTTP date (RFC 8594).
    sunset: Option<HeaderValue>,
    retired_from: Option<SystemTime>,
}

impl Version {
    /// `deprecated` and `sunset` are days since 1 January 1970.
    pub fn new(deprecated: Option<i64>, sunset: Option<i64>) -> Self {
        let value = |text: String| HeaderValue::from_str(&text).ok();
        let since = |day: i64| {
            let seconds = u64::try_from(day.saturating_mul(DAY)).unwrap_or(0);
            UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
        };
        Self {
            deprecation: deprecated.and_then(|day| value(format!("@{}", day * DAY))),
            sunset: sunset.and_then(|day| value(http_date(day))),
            retired_from: sunset.and_then(since),
        }
    }

    /// True from the sunset day on. The clock is read only with a sunset.
    pub(crate) fn retired(&self) -> bool {
        self.retired_from.is_some_and(|from| SystemTime::now() >= from)
    }

    /// Adds the headers. One that the handler set itself stays.
    pub(crate) fn mark(&self, response: &mut Response) {
        for (name, value) in [("deprecation", &self.deprecation), ("sunset", &self.sunset)] {
            if let Some(value) = value
                && !response.headers.iter().any(|(found, _)| found == name)
            {
                let name = HeaderName::from_static(name);
                response.headers.push((name, value.clone()));
            }
        }
    }
}

pub(crate) fn gone() -> Response {
    let message = "this version has been retired. Use a newer version of the API";
    error_response(StatusCode::GONE, "E_RETIRED", message, &[])
}

/// Such as `Fri, 01 Jan 2027 00:00:00 GMT`.
fn http_date(day: i64) -> String {
    // The civil calendar from a day number, by eras of 400 years that start in March.
    let shifted = day + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * of_year + 2) / 153;
    let date = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    // 1 January 1970 was a Thursday.
    let weekday = WEEKDAYS[(day + 4).rem_euclid(7) as usize];
    let month = MONTHS[(month - 1) as usize];
    format!("{weekday}, {date:02} {month} {year} 00:00:00 GMT")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headers_of_a_dated_version() {
        // 1 June 2026 and 1 January 2027.
        let version = Version::new(Some(20_605), Some(20_819));
        let mut response = Response::empty(StatusCode::OK);
        version.mark(&mut response);
        assert_eq!(response.headers[0].1, "@1780272000");
        assert_eq!(response.headers[1].1, "Fri, 01 Jan 2027 00:00:00 GMT");
    }

    #[test]
    fn dates_across_the_calendar() {
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(11_016), "Tue, 29 Feb 2000 00:00:00 GMT");
        assert_eq!(http_date(20_818), "Thu, 31 Dec 2026 00:00:00 GMT");
    }

    #[test]
    fn retired_from_the_sunset_day_on() {
        assert!(Version::new(Some(0), Some(1)).retired());
        assert!(!Version::new(Some(0), Some(1_000_000)).retired());
        assert!(!Version::new(Some(0), None).retired());
        assert!(!Version::new(None, None).retired());
    }
}
