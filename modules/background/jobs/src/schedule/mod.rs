//! When a scheduled job runs, and what to do with times that were missed.

pub(crate) mod cron;
#[cfg(test)]
mod golden;

use jiff::Timestamp;

use crate::schedule::cron::Cron;

/// The most times that one look passes. A longer stop is worked off over more looks.
const MAX_SCAN: usize = 10_000;

#[derive(Clone, Debug)]
pub(crate) enum When {
    /// Every so many seconds, counted from 1970, so all machines agree.
    Every(i64),
    Cron(Cron),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Misfire {
    Skip,
    RunOnce,
    CatchUp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Overlap {
    Allow,
    Skip,
    Queue,
}

#[derive(Clone, Debug)]
pub(crate) struct Schedule {
    pub(crate) when: When,
    /// A new text means a new next time.
    pub(crate) spec: String,
    pub(crate) misfire: Misfire,
    pub(crate) overlap: Overlap,
    pub(crate) grace: i64,
    pub(crate) max_catch_up: usize,
}

/// Microseconds since 1970 to a time.
fn time(micros: i64) -> Option<Timestamp> {
    Timestamp::from_microsecond(micros).ok()
}

impl Schedule {
    /// The first time after `micros`, in microseconds. `None`: there is none.
    pub(crate) fn next_after(&self, micros: i64) -> Option<i64> {
        match &self.when {
            When::Every(seconds) => {
                let step = seconds.saturating_mul(1_000_000);
                (step > 0).then(|| (micros.div_euclid(step) + 1).saturating_mul(step))
            }
            When::Cron(cron) => cron.next_after(time(micros)?).map(Timestamp::as_microsecond),
        }
    }

    /// `due` is the stored next time, which has come by `now`. Gives the times to
    /// run now, oldest first, and the next time to store.
    pub(crate) fn due(&self, due: i64, now: i64) -> Option<(Vec<i64>, i64)> {
        let keep = if self.misfire == Misfire::CatchUp { self.max_catch_up } else { 1 };
        let mut runs = std::collections::VecDeque::with_capacity(keep + 1);
        let mut slot = due;
        for _ in 0..MAX_SCAN {
            if slot > now {
                break;
            }
            runs.push_back(slot);
            if runs.len() > keep {
                runs.pop_front();
            }
            slot = self.next_after(slot)?;
        }
        // Still behind: move on, and apply the rule on the look that reaches now.
        if slot <= now {
            return Some((Vec::new(), slot));
        }
        if self.misfire == Misfire::Skip {
            runs.retain(|run| now - run <= self.grace.saturating_mul(1_000_000));
        }
        Some((runs.into(), slot))
    }

    /// How many of `runs` may start when `active` runs of this schedule wait or run.
    pub(crate) fn allowed(&self, runs: usize, active: i64) -> usize {
        match self.overlap {
            Overlap::Allow => runs,
            Overlap::Skip => usize::from(active == 0).min(runs),
            // One runs and one waits, at most.
            Overlap::Queue => usize::try_from(2 - active.min(2)).unwrap_or(0).min(runs),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Misfire, Overlap, Schedule, When};

    const S: i64 = 1_000_000;

    fn every(misfire: Misfire, overlap: Overlap) -> Schedule {
        Schedule { when: When::Every(10), spec: "every:10".into(), misfire, overlap, grace: 3, max_catch_up: 2 }
    }

    #[test]
    fn missed_times_follow_the_rule() {
        let due = |misfire| every(misfire, Overlap::Skip).due(10 * S, 45 * S).expect("times");
        assert_eq!(due(Misfire::RunOnce), (vec![40 * S], 50 * S));
        assert_eq!(due(Misfire::Skip), (vec![], 50 * S));
        assert_eq!(due(Misfire::CatchUp), (vec![30 * S, 40 * S], 50 * S));
        let near = every(Misfire::Skip, Overlap::Skip).due(10 * S, 12 * S).expect("times");
        assert_eq!(near, (vec![10 * S], 20 * S));
    }

    #[test]
    fn overlap_limits_the_new_runs() {
        let allowed = |overlap, active| every(Misfire::CatchUp, overlap).allowed(2, active);
        assert_eq!(allowed(Overlap::Allow, 5), 2);
        assert_eq!(allowed(Overlap::Skip, 0), 1);
        assert_eq!(allowed(Overlap::Skip, 1), 0);
        assert_eq!(allowed(Overlap::Queue, 0), 2);
        assert_eq!(allowed(Overlap::Queue, 1), 1);
        assert_eq!(allowed(Overlap::Queue, 2), 0);
    }
}
