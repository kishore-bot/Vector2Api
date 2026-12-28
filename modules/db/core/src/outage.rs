//! While the database is away every request fails the same way. The log takes one
//! line at the start, one summary every `EVERY`, and one line when it is back.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(10);
/// A success right after a failure is one good connection among bad ones, not the
/// end of the outage.
const CALM: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct Outage {
    /// Read after every statement, so it is the only thing that costs then.
    down: AtomicBool,
    told: Mutex<Option<Told>>,
}

struct Told {
    line: Instant,
    failure: Instant,
    held: u64,
}

impl Outage {
    /// A statement found no database. The line for the log, or none when this
    /// failure is only counted.
    pub(crate) fn lost(&self, fault: &str, now: Instant) -> Option<String> {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(state) = told.as_mut() else {
            *told = Some(Told { line: now, failure: now, held: 0 });
            self.down.store(true, Relaxed);
            return Some(format!("{fault}; further failures to reach the database are counted"));
        };
        state.failure = now;
        state.held += 1;
        if now.saturating_duration_since(state.line) < EVERY {
            return None;
        }
        let held = std::mem::take(&mut state.held);
        state.line = now;
        Some(format!("the database still cannot be reached: {held} more failures"))
    }

    /// The database answered. The line that ends an outage, with what was counted
    /// and not yet told.
    pub(crate) fn reached(&self, now: impl FnOnce() -> Instant) -> Option<String> {
        if !self.down.load(Relaxed) {
            return None;
        }
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let now = now();
        if now.saturating_duration_since(told.as_ref()?.failure) < CALM {
            return None;
        }
        let state = told.take()?;
        self.down.store(false, Relaxed);
        Some(format!("the database answers again: {} more failures before that", state.held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outage_is_one_line_then_summaries_then_the_end() {
        let outage = Outage::default();
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        assert_eq!(outage.reached(|| unreachable!("not down")), None);
        assert!(outage.lost("refused", at(0)).expect("first").starts_with("refused"));
        for _ in 0..1000 {
            assert_eq!(outage.lost("refused", at(3)), None);
        }
        let summary = outage.lost("refused", at(10)).expect("summary");
        assert!(summary.ends_with("1001 more failures"), "{summary}");
        assert_eq!(outage.lost("refused", at(11)), None);
        // At once after a failure: not yet the end.
        assert_eq!(outage.reached(|| at(11)), None);
        let back = outage.reached(|| at(13)).expect("back");
        assert!(back.contains("again: 1 more"), "{back}");
        assert_eq!(outage.reached(|| at(14)), None);
        assert!(outage.lost("refused", at(15)).is_some());
    }
}
