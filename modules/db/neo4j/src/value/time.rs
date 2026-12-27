//! Times as Neo4j keeps them: fixed-width UTC text with six digits of microseconds,
//! so the text order is the time order (as 1.0.0 `isoformat(timespec="microseconds")`).

const DAY: i64 = 86_400_000_000;

/// `2026-01-02T03:04:05.000600+00:00` for microseconds since 1970 (UTC).
///
/// # Errors
/// The year is outside 1 to 9999, which the text cannot show.
pub fn text(micros: i64) -> Result<String, String> {
    let days = micros.div_euclid(DAY);
    let rest = micros.rem_euclid(DAY);
    let (year, month, day) = civil(days);
    if !(1..=9999).contains(&year) {
        return Err(format!("the year {year} is outside 1 to 9999"));
    }
    let seconds = rest / 1_000_000;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}+00:00",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        rest % 1_000_000
    ))
}

/// Reads the text that `text` writes. Anything else is not a time of this module.
///
/// # Errors
/// The text is not in the form that `text` writes.
pub fn parse(text: &str) -> Result<i64, String> {
    let bytes = text.as_bytes();
    let shape_ok = bytes.len() == 32
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'.'
        && text.ends_with("+00:00");
    if !shape_ok {
        return Err(format!("{text:?} is not a time of this database"));
    }
    let number = |from: usize, to: usize| -> Result<i64, String> {
        text.get(from..to)
            .and_then(|part| part.parse::<i64>().ok())
            .ok_or_else(|| format!("{text:?} is not a time of this database"))
    };
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let micro = number(20, 26)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return Err(format!("{text:?} is not a time of this database"));
    }
    let days = days_from_civil(year, month, day);
    Ok(days * DAY + (hour * 3600 + minute * 60 + second) * 1_000_000 + micro)
}

/// The civil date of a day count since 1970-01-01 (proleptic Gregorian).
fn civil(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// The day count since 1970-01-01 of a civil date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_six_digits_and_reads_them_back() {
        let micros = 1_767_323_045_000_600; // 2026-01-02T03:04:05.000600
        let written = text(micros).unwrap();
        assert_eq!(written, "2026-01-02T03:04:05.000600+00:00");
        assert_eq!(parse(&written).unwrap(), micros);
    }

    #[test]
    fn zero_microseconds_keep_their_six_digits() {
        assert_eq!(text(0).unwrap(), "1970-01-01T00:00:00.000000+00:00");
    }

    #[test]
    fn text_order_is_time_order() {
        let early = text(1_000).unwrap();
        let late = text(2_000_000).unwrap();
        assert!(early < late);
    }

    #[test]
    fn other_forms_are_refused() {
        assert!(parse("2026-01-02T03:04:05+00:00").is_err());
        assert!(parse("2026-01-02T03:04:05.000600Z").is_err());
    }
}
