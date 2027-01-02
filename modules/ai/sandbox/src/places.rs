//! The places of `runs`, shared between tenants: while another tenant used the
//! sandbox in the last hour, one tenant that holds a place does not get the last
//! free one.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const LATELY: Duration = Duration::from_secs(3600);

#[derive(Default)]
struct Taken {
    running: usize,
    /// Only tenants that hold a place now, so at most `runs` names.
    held: HashMap<String, usize>,
    /// The two tenants that asked last: enough to know whether there is another one.
    last: [Option<(String, Instant)>; 2],
}

#[derive(Default)]
pub(crate) struct Places(Mutex<Taken>);

impl Places {
    /// Takes one of `runs` places for `tenant`; false when none is for it.
    pub(crate) fn take(&self, tenant: &str, runs: usize, now: Instant) -> bool {
        let mut taken = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !taken.last[0].as_ref().is_some_and(|(name, _)| name == tenant) {
            taken.last[1] = taken.last[0].take();
        }
        taken.last[0] = Some((tenant.to_owned(), now));
        let mine = taken.held.get(tenant).copied().unwrap_or(0);
        let shared = taken.last[1].as_ref().is_some_and(|(_, at)| now.duration_since(*at) < LATELY);
        // The last free place is not for one that holds a place already.
        if taken.running >= runs || (shared && runs >= 2 && mine > 0 && taken.running + 1 == runs) {
            return false;
        }
        taken.running += 1;
        taken.held.insert(tenant.to_owned(), mine + 1);
        true
    }

    pub(crate) fn give_back(&self, tenant: &str) {
        let mut taken = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        taken.running = taken.running.saturating_sub(1);
        if let Some(mine) = taken.held.get_mut(tenant) {
            *mine -= 1;
            if *mine == 0 {
                taken.held.remove(tenant);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_tenant_takes_all_only_while_it_is_alone() {
        let places = Places::default();
        let start = Instant::now();
        assert!((0..3).all(|_| places.take("a", 3, start)));
        assert!(!places.take("a", 3, start), "full");
        (0..3).for_each(|_| places.give_back("a"));
        // Another one asked: the last place is kept from a tenant with all the others.
        assert!(places.take("b", 3, start));
        places.give_back("b");
        assert!(places.take("a", 3, start) && places.take("a", 3, start));
        assert!(!places.take("a", 3, start));
        assert!(places.take("b", 3, start));
        places.give_back("b");
        (0..2).for_each(|_| places.give_back("a"));
        // Two tenants hold the others: one of them does not get the last free place, a third does.
        assert!(places.take("a", 4, start) && places.take("a", 4, start) && places.take("b", 4, start));
        assert!(!places.take("a", 4, start), "the last free place");
        assert!(places.take("c", 4, start));
        (0..2).for_each(|_| places.give_back("a"));
        places.give_back("b");
        places.give_back("c");
        // An hour later it is alone again.
        assert!(places.take("a", 3, start + LATELY));
    }

    #[test]
    fn one_place_is_for_whoever_comes() {
        let places = Places::default();
        let now = Instant::now();
        assert!(places.take("a", 1, now));
        places.give_back("a");
        assert!(places.take("b", 1, now));
        places.give_back("b");
        assert!(places.take("a", 1, now));
    }
}
