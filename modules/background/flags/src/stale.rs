//! Values that are not renewed stay as they are, so that a switch does not turn by
//! itself when the database is away. The log says so.

use std::time::Duration;

const OLD: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(600);

/// What was said of the age of the values.
#[derive(Default)]
pub(crate) struct Stale {
    said: Option<Duration>,
}

impl Stale {
    /// What to log after one try to renew. `age` is that of the values in use.
    pub(crate) fn after(&mut self, failed: bool, age: Duration) -> Option<String> {
        if !failed {
            return self.said.take().map(|_| "flags: the database answers again; the values are current".to_owned());
        }
        if age < OLD || self.said.is_some_and(|at| age < at + AGAIN) {
            return None;
        }
        self.said = Some(age);
        Some(format!(
            "flags: the values are {} min old, because the database does not answer. They stay as they are",
            age.as_secs() / 60
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_values_are_said_after_a_minute_then_every_ten_and_once_when_back() {
        let mut stale = Stale::default();
        let at = |stale: &mut Stale, seconds, failed| stale.after(failed, Duration::from_secs(seconds));
        assert_eq!(at(&mut stale, 59, true), None);
        assert!(at(&mut stale, 61, true).expect("said").contains("1 min old"));
        assert_eq!(at(&mut stale, 660, true), None);
        assert!(at(&mut stale, 661, true).expect("again").contains("11 min old"));
        assert!(at(&mut stale, 1, false).expect("back").contains("answers again"));
        assert_eq!(at(&mut stale, 1, false), None);
        // A short break is not worth a second line.
        assert_eq!(at(&mut stale, 30, true), None);
        assert_eq!(at(&mut stale, 1, false), None);
    }
}
