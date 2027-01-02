//! What each tenant and user spent, for as long as the month runs. Most names here
//! do nothing now, so an entry is small: 32 bytes, without the name itself.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};

use crate::quota::Key;

/// The most names with spend in one month. It is what a table of 2^20 places takes
/// before it doubles, about 35 MB.
pub(crate) const MAX_NAMES: usize = 917_504;

struct Sum {
    day: u64,
    day_cost: u64,
    month_cost: u64,
}

/// The sums of one month. A name stands here as a hash with a key of this process, so
/// nobody can look for two names that share one; by chance even a full table has two
/// with a probability of about 1 to 40 million, and then they share a budget.
#[derive(Default)]
pub(crate) struct Spent {
    names: RandomState,
    month: u64,
    sums: HashMap<u64, Sum>,
    /// The log was told in this month that the table is full.
    told: bool,
}

impl Spent {
    /// A new month starts with nothing spent. Call it before every use.
    pub(crate) fn turn(&mut self, month: u64) {
        if self.month != month {
            self.month = month;
            self.sums = HashMap::new();
            self.told = false;
        }
    }

    /// What `key` spent today and in this month.
    pub(crate) fn of(&self, key: &Key, day: u64) -> (u64, u64) {
        self.sums
            .get(&self.names.hash_one(key))
            .map_or((0, 0), |sum| (if sum.day == day { sum.day_cost } else { 0 }, sum.month_cost))
    }

    /// Whether the names of one call find a place.
    pub(crate) fn takes(&self, keys: &[Key]) -> bool {
        let new = keys.iter().filter(|key| !self.sums.contains_key(&self.names.hash_one(key))).count();
        self.sums.len() + new <= MAX_NAMES
    }

    /// True once in a month: the table is full, and the log should say so.
    pub(crate) fn tell(&mut self) -> bool {
        !std::mem::replace(&mut self.told, true)
    }

    /// Adds `cost`. With 0 it only keeps the place, for a call that runs now.
    pub(crate) fn add(&mut self, key: &Key, day: u64, cost: u64) {
        let sum = self.sums.entry(self.names.hash_one(key)).or_insert(Sum { day, day_cost: 0, month_cost: 0 });
        if sum.day != day {
            sum.day = day;
            sum.day_cost = 0;
        }
        sum.day_cost = sum.day_cost.saturating_add(cost);
        sum.month_cost = sum.month_cost.saturating_add(cost);
    }
}

#[cfg(test)]
mod tests {
    use super::{Key, MAX_NAMES, Spent, Sum};

    fn user(name: &str) -> Key {
        Key::User("shop".into(), name.into())
    }

    #[test]
    fn a_new_day_forgets_the_day_and_a_new_month_everything() {
        let mut spent = Spent::default();
        spent.turn(7);
        spent.add(&user("ann"), 100, 5);
        spent.add(&user("ann"), 100, 2);
        assert_eq!(spent.of(&user("ann"), 100), (7, 7));
        assert_eq!(spent.of(&user("bob"), 100), (0, 0));
        // The same name in another tenant is somebody else.
        assert_eq!(spent.of(&Key::User("other".into(), "ann".into()), 100), (0, 0));
        assert_eq!(spent.of(&user("ann"), 101), (0, 7));
        spent.add(&user("ann"), 101, 1);
        assert_eq!(spent.of(&user("ann"), 101), (1, 8));
        spent.turn(7);
        assert_eq!(spent.of(&user("ann"), 101), (1, 8));
        spent.turn(8);
        assert_eq!(spent.of(&user("ann"), 101), (0, 0));
    }

    #[test]
    fn a_full_table_takes_who_is_in_it_and_says_so_once_a_month() {
        let mut spent = Spent::default();
        spent.turn(7);
        spent.add(&user("ann"), 100, 5);
        let full = MAX_NAMES as u64;
        let mut hash = 0;
        while (spent.sums.len() as u64) < full {
            spent.sums.insert(hash, Sum { day: 100, day_cost: 1, month_cost: 1 });
            hash += 1;
        }
        assert!(spent.takes(&[user("ann")]) && !spent.takes(&[user("ann"), user("new")]));
        assert!(spent.tell() && !spent.tell());
        spent.turn(8);
        assert!(spent.takes(&[user("ann"), user("new")]) && spent.tell());
    }
}
