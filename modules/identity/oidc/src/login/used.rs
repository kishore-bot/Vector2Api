//! The `state` values that were answered already, until they expire. One list in
//! each worker: across workers the provider's one-time code is what holds.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

const MAX_USED: usize = 10_000;

#[derive(Default)]
pub(crate) struct Used(Mutex<HashMap<String, u64>>);

impl Used {
    /// Marks `state`. `false`: it was used before. A full list forgets those that
    /// end first: to refuse would let one client lock everybody out of the login.
    pub(crate) fn take(&self, state: &str, until: u64, now: u64) -> bool {
        let mut used = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if used.len() >= MAX_USED {
            used.retain(|_, until| *until > now);
        }
        if used.contains_key(state) {
            return false;
        }
        if used.len() >= MAX_USED {
            // A tenth at once, so that a full list is not sorted for each login.
            let mut ends: Vec<u64> = used.values().copied().collect();
            let (_, last, _) = ends.select_nth_unstable(MAX_USED / 10);
            let last = *last;
            let mut over = used.len() - MAX_USED + MAX_USED / 10;
            used.retain(|_, until| {
                let goes = over > 0 && *until <= last;
                over -= usize::from(goes);
                !goes
            });
        }
        used.insert(state.to_owned(), until);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_USED, Used};

    #[test]
    fn a_full_list_forgets_the_oldest_and_goes_on() {
        let used = Used::default();
        for number in 0..MAX_USED as u64 {
            assert!(used.take(&number.to_string(), 1_000 + number, 0));
        }
        assert!(!used.take("9999", 20_000, 0), "used before");
        assert!(used.take("new", 20_000, 0));
        assert!(!used.take("new", 20_000, 0));
        assert!(!used.take("5000", 20_000, 0), "a newer one is still known");
        assert!(used.0.lock().expect("a lock").len() <= MAX_USED);
        // All end at the same moment: still room for the next.
        let used = Used::default();
        for number in 0..=MAX_USED {
            assert!(used.take(&number.to_string(), 1_000, 0));
        }
    }
}
