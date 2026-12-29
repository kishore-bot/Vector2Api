//! Counts of requests with their histogram: adding, subtracting and percentiles.

use serde::{Deserialize, Serialize};

/// 2xx, 3xx, 4xx, 5xx and cancelled.
pub const CLASSES: usize = 5;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub classes: [u64; CLASSES],
    pub slow: u64,
    pub sum_ns: u64,
    /// One for each limit of the engine, and one above the last.
    pub buckets: Vec<u64>,
}

/// The counts of one route. Both texts are empty for requests without a route.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Total {
    pub method: String,
    pub route: String,
    /// The status; 1 for no answer, 0 for further statuses joined together.
    pub status: u16,
    pub counts: Counts,
}

impl Counts {
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.classes.iter().fold(0, |sum, count| sum.saturating_add(*count))
    }

    /// Answers of the server's own fault (5xx).
    #[must_use]
    pub fn errors(&self) -> u64 {
        self.classes[3]
    }

    pub fn add(&mut self, other: &Self) {
        for (mine, theirs) in self.classes.iter_mut().zip(other.classes) {
            *mine = mine.saturating_add(theirs);
        }
        self.slow = self.slow.saturating_add(other.slow);
        self.sum_ns = self.sum_ns.saturating_add(other.sum_ns);
        if self.buckets.len() < other.buckets.len() {
            self.buckets.resize(other.buckets.len(), 0);
        }
        for (mine, theirs) in self.buckets.iter_mut().zip(&other.buckets) {
            *mine = mine.saturating_add(*theirs);
        }
    }

    /// What came after `older`, which is an earlier reading of the same counts.
    #[must_use]
    pub fn since(&self, older: &Self) -> Self {
        let old = |at: usize| older.buckets.get(at).copied().unwrap_or(0);
        Self {
            classes: std::array::from_fn(|at| self.classes[at].saturating_sub(older.classes[at])),
            slow: self.slow.saturating_sub(older.slow),
            sum_ns: self.sum_ns.saturating_sub(older.sum_ns),
            buckets: self.buckets.iter().enumerate().map(|(at, count)| count.saturating_sub(old(at))).collect(),
        }
    }

    /// The time in milliseconds below which the part `q` of the requests ended,
    /// by a straight line inside its bucket: wrong by less than the bucket is
    /// wide. Above the last limit it says that limit. `None` without requests.
    #[must_use]
    pub fn percentile_ms(&self, bounds_ns: &[u64], q: f64) -> Option<f64> {
        let all: u64 = self.buckets.iter().sum();
        if all == 0 || bounds_ns.is_empty() {
            return None;
        }
        let wanted = q.clamp(0.0, 1.0) * all as f64;
        let mut below = 0_u64;
        for (at, count) in self.buckets.iter().enumerate() {
            if *count > 0 && (below + count) as f64 >= wanted {
                let Some(&upper) = bounds_ns.get(at) else {
                    break;
                };
                let lower = at.checked_sub(1).map_or(0, |before| bounds_ns[before]);
                let part = ((wanted - below as f64) / *count as f64).clamp(0.0, 1.0);
                return Some((lower as f64 + (upper - lower) as f64 * part) / 1e6);
            }
            below += count;
        }
        bounds_ns.last().map(|last| *last as f64 / 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::Counts;

    #[test]
    fn a_percentile_stays_inside_the_bucket_of_the_true_value() {
        let bounds = [1_000_000, 2_000_000, 4_000_000];
        let mut counts = Counts { buckets: vec![0; 4], ..Counts::default() };
        assert_eq!(counts.percentile_ms(&bounds, 0.5), None);
        counts.buckets = vec![50, 45, 5, 0];
        let within = |q: f64, low: f64, high: f64| {
            let found = counts.percentile_ms(&bounds, q).expect("requests");
            assert!(found >= low && found <= high, "{q}: {found}");
        };
        within(0.5, 0.0, 1.0);
        within(0.95, 1.0, 2.0);
        within(0.99, 2.0, 4.0);
        counts.buckets = vec![0, 0, 0, 1];
        assert_eq!(counts.percentile_ms(&bounds, 0.5), Some(4.0));
    }

    #[test]
    fn since_is_the_reverse_of_add_and_never_goes_below_zero() {
        let older = Counts { classes: [1, 0, 0, 0, 0], slow: 1, sum_ns: 5, buckets: vec![1] };
        let mut newer = older.clone();
        newer.add(&Counts { classes: [2, 0, 0, 1, 0], slow: 0, sum_ns: 7, buckets: vec![3] });
        assert_eq!(newer.since(&older).requests(), 3);
        assert_eq!(older.since(&newer).requests(), 0);
    }
}
