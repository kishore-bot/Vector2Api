//! Numbers over time: what came in each ten seconds, by route. Bounded by the
//! number of slots and of routes in each.

use std::collections::{BTreeMap, VecDeque};

use v2_observe_wire::{Counts, Total};

use crate::snapshot::Point;

pub(crate) const SLOT_S: u64 = 10;
/// Ten minutes.
pub(crate) const SLOTS: usize = 60;
/// More routes than this in one slot are counted together as `(other)`.
pub(crate) const ROUTES: usize = 256;

type Key = (String, String);

#[derive(Default)]
pub(crate) struct History {
    slots: VecDeque<(u64, BTreeMap<Key, Counts>)>,
}

impl History {
    /// Adds what a route got since the last reading, in the slot of `now_s`.
    pub(crate) fn add(&mut self, now_s: u64, total: &Total, delta: &Counts) {
        let start = now_s - now_s % SLOT_S;
        if self.slots.back().is_none_or(|(last, _)| *last < start) {
            if self.slots.len() == SLOTS {
                self.slots.pop_front();
            }
            self.slots.push_back((start, BTreeMap::new()));
        }
        let Some((_, routes)) = self.slots.back_mut() else {
            return;
        };
        let mut key = (total.method.clone(), total.route.clone());
        if routes.len() >= ROUTES && !routes.contains_key(&key) {
            key = (String::new(), "(other)".to_owned());
        }
        routes.entry(key).or_default().add(delta);
    }

    /// Each slot of the last ten minutes, all routes together.
    pub(crate) fn series(&self, now_s: u64) -> Vec<Point> {
        self.within(now_s, SLOT_S * SLOTS as u64)
            .map(|(start_s, routes)| {
                let mut counts = Counts::default();
                routes.values().for_each(|one| counts.add(one));
                Point { start_s: *start_s, counts }
            })
            .collect()
    }

    /// The last minute by route.
    pub(crate) fn minute(&self, now_s: u64) -> Vec<Total> {
        let mut sum: BTreeMap<&Key, Counts> = BTreeMap::new();
        for (_, routes) in self.within(now_s, 60) {
            for (key, counts) in routes {
                sum.entry(key).or_default().add(counts);
            }
        }
        sum.into_iter()
            .map(|((method, route), counts)| Total { method: method.clone(), route: route.clone(), status: 0, counts })
            .collect()
    }

    fn within(&self, now_s: u64, seconds: u64) -> impl Iterator<Item = &(u64, BTreeMap<Key, Counts>)> {
        self.slots.iter().filter(move |(start, _)| start + seconds > now_s)
    }
}
