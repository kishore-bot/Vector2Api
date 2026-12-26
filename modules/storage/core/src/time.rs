//! Time for signatures: the compact UTC stamp that providers use, from whole seconds
//! since 1970. Calendar arithmetic from the day count, so no time crate is needed.

/// `(YYYYMMDDTHHMMSSZ, YYYYMMDD)` for `secs` since 1970-01-01 UTC.
pub fn stamps(secs: u64) -> (String, String) {
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX);
    let rest = secs % 86_400;
    let (year, month, day) = civil(days);
    let date = format!("{year:04}{month:02}{day:02}");
    let stamp = format!("{date}T{:02}{:02}{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60);
    (stamp, date)
}

/// The civil date of a day count from 1970-01-01 (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_dates() {
        assert_eq!(stamps(0), ("19700101T000000Z".to_owned(), "19700101".to_owned()));
        // 2015-08-30 12:36:00 UTC.
        assert_eq!(stamps(1_440_938_160).0, "20150830T123600Z");
        assert_eq!(stamps(951_782_400).1, "20000229");
    }
}
