//! A five field cron line in a named time zone, as in 1.0.0: a wall minute that
//! summer time skips does not run, and one that comes twice runs twice.
//!
//! Own code and `chrono-tz`: the fields are few, and these two rules are a choice
//! that a crate for cron would make for us.

use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
/// A leap day comes within eight years; a line without a time in nine has none.
const DAYS: u32 = 366 * 9;

#[derive(Clone, Debug)]
pub(crate) struct Cron {
    zone: Tz,
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days: Vec<u32>,
    months: Vec<u32>,
    weekdays: Vec<u32>,
    /// Day of month and weekday are both said: one of them is enough.
    either: bool,
}

/// The values of one field: numbers, names, ranges, lists and steps.
fn field(text: &str, first: u32, last: u32, names: &[&str]) -> Option<Vec<u32>> {
    let number = |word: &str| -> Option<u32> {
        if let Some(at) = names.iter().position(|name| *name == word) {
            return u32::try_from(at).ok().map(|at| at + first);
        }
        let digits = !word.is_empty() && word.len() <= 2 && word.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| word.parse().ok()).flatten()
    };
    let mut found = Vec::new();
    for part in text.split(',') {
        let (group, step) = match part.split_once('/') {
            Some((group, step)) => (group, Some(step.parse::<u32>().ok()?)),
            None => (part, None),
        };
        let stride = step.unwrap_or(1);
        if stride < 1 || stride > last - first + 1 {
            return None;
        }
        let (low, high) = if group == "*" {
            (first, last)
        } else if let Some((low, high)) = group.split_once('-') {
            (number(low)?, number(high)?)
        } else {
            let low = number(group)?;
            (low, if step.is_some() { last } else { low })
        };
        if !(first <= low && low <= high && high <= last) {
            return None;
        }
        found.extend((low..=high).step_by(stride as usize));
    }
    found.sort_unstable();
    found.dedup();
    Some(found)
}

impl Cron {
    /// # Errors
    /// The text says what to change.
    pub(crate) fn parse(line: &str, zone: &str) -> Result<Self, String> {
        let line = line.to_ascii_lowercase();
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts.as_slice() else {
            return Err("cron needs five fields: minute, hour, day, month, weekday".into());
        };
        let zone: Tz = zone.parse().map_err(|_| "set timezone to a named time zone such as Europe/Berlin")?;
        let read = |text, first, last, names: &[&str], what: &str| {
            field(text, first, last, names).ok_or_else(|| format!("the cron {what} is {text}; use {first} to {last}"))
        };
        let mut weekdays = read(weekday, 0, 7, &WEEKDAYS, "weekday")?;
        for day in &mut weekdays {
            *day %= 7;
        }
        let made = Self {
            zone,
            minutes: read(minute, 0, 59, &[], "minute")?,
            hours: read(hour, 0, 23, &[], "hour")?,
            days: read(day, 1, 31, &[], "day")?,
            months: read(month, 1, 12, &MONTHS, "month")?,
            weekdays,
            either: !(day.starts_with('*') || weekday.starts_with('*')),
        };
        let longest = |month: u32| match month {
            2 => 29,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        let most = made.months.iter().copied().map(longest).max().unwrap_or(31);
        if !made.either && made.days.first().is_some_and(|day| *day > most) {
            return Err("this cron day is in none of the months".into());
        }
        Ok(made)
    }

    fn matches(&self, day: NaiveDate) -> bool {
        if !self.months.contains(&day.month()) {
            return false;
        }
        let of_month = self.days.contains(&day.day());
        let of_week = self.weekdays.contains(&day.weekday().num_days_from_sunday());
        if self.either { of_month || of_week } else { of_month && of_week }
    }

    /// The first time after `now`.
    pub(crate) fn next_after(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let mut day = now.with_timezone(&self.zone).date_naive().pred_opt()?;
        let mut best: Option<DateTime<Utc>> = None;
        for _ in 0..DAYS {
            // No zone is more than a day away from UTC.
            let start = day.and_time(NaiveTime::MIN).and_utc();
            if best.is_some_and(|best| start - Duration::days(1) >= best) {
                return best;
            }
            if self.matches(day) {
                self.on(day, now, &mut best);
            }
            day = day.succ_opt()?;
        }
        best
    }

    fn on(&self, day: NaiveDate, now: DateTime<Utc>, best: &mut Option<DateTime<Utc>>) {
        for &hour in &self.hours {
            for &minute in &self.minutes {
                let Some(wall) = day.and_hms_opt(hour, minute, 0) else { continue };
                let times = match self.zone.from_local_datetime(&wall) {
                    LocalResult::Single(one) => [Some(one), None],
                    LocalResult::Ambiguous(first, second) => [Some(first), Some(second)],
                    LocalResult::None => [None, None],
                };
                for time in times.into_iter().flatten() {
                    let time = time.with_timezone(&Utc);
                    if now < time && best.is_none_or(|best| time < best) {
                        *best = Some(time);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};

    use super::Cron;

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().expect("a time")
    }

    fn after(line: &str, zone: &str, now: &str) -> DateTime<Utc> {
        Cron::parse(line, zone).expect("good").next_after(at(now)).expect("a time")
    }

    #[test]
    fn a_skipped_hour_does_not_run() {
        // Berlin goes from 02:00 to 03:00 on 28 March 2027: there is no 02:30.
        let next = after("30 2 * * *", "Europe/Berlin", "2027-03-27T12:00:00Z");
        assert_eq!(next, at("2027-03-29T00:30:00Z"));
    }

    #[test]
    fn a_double_hour_runs_twice() {
        // 02:30 comes twice on 31 October 2027.
        let first = after("30 2 * * *", "Europe/Berlin", "2027-10-30T12:00:00Z");
        assert_eq!(first, at("2027-10-31T00:30:00Z"));
        let second = after("30 2 * * *", "Europe/Berlin", "2027-10-31T00:30:00Z");
        assert_eq!(second, at("2027-10-31T01:30:00Z"));
    }

    #[test]
    fn day_and_weekday_are_each_enough_when_both_are_said() {
        assert_eq!(after("0 0 13 * fri", "UTC", "2027-01-01T00:00:00Z"), at("2027-01-08T00:00:00Z"));
        assert_eq!(after("*/15 * * * *", "UTC", "2027-01-01T00:14:00Z"), at("2027-01-01T00:15:00Z"));
    }

    #[test]
    fn mistakes_are_refused() {
        for line in ["* * * *", "60 * * * *", "* * 31 2 *", "5-1 * * * *", "*/0 * * * *"] {
            assert!(Cron::parse(line, "UTC").is_err(), "{line}");
        }
        assert!(Cron::parse("0 0 * * *", "Nowhere").is_err());
    }
}
