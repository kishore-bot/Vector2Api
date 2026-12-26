//! Times between Vector2API (microseconds since 1970, UTC) and MySQL's DATETIME(6).
//! The session time zone is +00:00, so a DATETIME is UTC and holds no offset.
//! Only the years 1 to 9999 exist, as in Python.

use mysql_async::Value;
use v2_db::driver::Fault;

const DAY: i64 = 86_400_000_000;
const SECOND: i64 = 1_000_000;

/// Year, month, day, hour, minute, second and microseconds of a time.
type Parts = (i64, i64, i64, i64, i64, i64, i64);

/// Days from 1970-01-01 to the civil date (proleptic Gregorian, Howard Hinnant's rule).
#[must_use]
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The civil date (year, month, day) of a day count since 1970-01-01.
#[must_use]
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The DATETIME(6) value of a time. A year outside 1 to 9999 is refused.
///
/// # Errors
/// The year is outside 1 to 9999.
pub fn to_value(micros: i64) -> Result<Value, Fault> {
    let (year, month, day, hour, minute, second, fraction) = parts(micros)?;
    Ok(Value::Date(
        u16::try_from(year).map_err(|_| out_of_range(year))?,
        u8::try_from(month).unwrap_or(0),
        u8::try_from(day).unwrap_or(0),
        u8::try_from(hour).unwrap_or(0),
        u8::try_from(minute).unwrap_or(0),
        u8::try_from(second).unwrap_or(0),
        u32::try_from(fraction).unwrap_or(0),
    ))
}

/// The time of a DATETIME or DATE value, as microseconds since 1970 (UTC).
///
/// # Errors
/// The date is not a real date in the years 1 to 9999.
pub fn from_parts(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8, micro: u32) -> Result<i64, Fault> {
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(Fault::Form(format!("the date {year}-{month:02}-{day:02} is not a time")));
    }
    let days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
    Ok(days * DAY
        + (i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)) * SECOND
        + i64::from(micro))
}

/// The stored text of a time, `YYYY-MM-DD HH:MM:SS.ffffff`, as MySQL reads it. Used
/// for the items of a JSON array, so that they compare with a DATETIME column.
///
/// # Errors
/// The year is outside 1 to 9999.
pub fn stored_text(micros: i64) -> Result<String, Fault> {
    let (year, month, day, hour, minute, second, fraction) = parts(micros)?;
    Ok(format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{fraction:06}"
    ))
}

/// The date text of a DATE value, `YYYY-MM-DD`.
#[must_use]
pub fn date_text(year: u16, month: u8, day: u8) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

fn parts(micros: i64) -> Result<Parts, Fault> {
    let days = micros.div_euclid(DAY);
    let rest = micros.rem_euclid(DAY);
    let (year, month, day) = civil_from_days(days);
    if !(1..=9999).contains(&year) {
        return Err(out_of_range(year));
    }
    let seconds = rest / SECOND;
    Ok((
        year,
        month,
        day,
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        rest % SECOND,
    ))
}

fn out_of_range(year: i64) -> Fault {
    Fault::Form(format!("the year {year} is outside 1 to 9999"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_epoch_is_day_zero() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }

    #[test]
    fn days_round_trip_over_the_whole_range() {
        for days in [-719_162, -1, 0, 1, 10_957, 20_454, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
    }

    #[test]
    fn stored_text_always_has_six_digits() {
        assert_eq!(stored_text(0).unwrap(), "1970-01-01 00:00:00.000000");
        assert_eq!(stored_text(1_500_000).unwrap(), "1970-01-01 00:00:01.500000");
    }

    #[test]
    fn a_value_round_trips() {
        let micros = 1_798_279_200_123_456_i64; // a time in late 2026
        let Value::Date(y, mo, d, h, mi, s, us) = to_value(micros).unwrap() else {
            panic!("a date value");
        };
        assert_eq!(from_parts(y, mo, d, h, mi, s, us).unwrap(), micros);
    }

    #[test]
    fn years_outside_1_to_9999_are_refused() {
        assert!(stored_text(-719_163 * DAY).is_err());
        assert!(from_parts(0, 1, 1, 0, 0, 0, 0).is_err());
    }
}
