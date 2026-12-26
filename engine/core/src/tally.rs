//! Exact numbers of every request, kept or not by the sampling: per route, atomics
//! only, a histogram of a fixed size. The memory is set once, by the routes.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use crate::pulse::Outcome;

/// Upper limits of the histogram, in microseconds. A time on a limit counts below
/// it. The limits that OpenTelemetry recommends for request times are among them.
const BOUNDS_US: [u64; 40] = [
    50, 100, 250, 500, 750, 1_000, 1_500, 2_000, 2_500, 3_000, 4_000, 5_000, 6_000, 7_500, 10_000, 15_000,
    20_000, 25_000, 30_000, 40_000, 50_000, 60_000, 75_000, 100_000, 150_000, 200_000, 250_000, 350_000,
    500_000, 750_000, 1_000_000, 1_500_000, 2_000_000, 2_500_000, 3_500_000, 5_000_000, 7_500_000,
    10_000_000, 30_000_000, 60_000_000,
];
/// One bucket for each limit, and one above the last.
const BUCKETS: usize = BOUNDS_US.len() + 1;
/// The classes of a result: 2xx, 3xx, 4xx, 5xx, and no answer (cancelled).
pub const CLASSES: usize = 5;
/// The methods a record names (RFC 9110, PATCH, QUERY). Any other is `_OTHER`.
pub(crate) const METHODS: [&str; 11] =
    ["_OTHER", "GET", "HEAD", "POST", "PUT", "DELETE", "CONNECT", "OPTIONS", "TRACE", "PATCH", "QUERY"];
/// Different statuses counted apart for one route; further ones are joined.
const STATUSES: usize = 8;
/// The status of a total of joined statuses.
pub const OTHER_STATUS: u16 = 0;
/// The status of a total of requests that got no answer.
pub const NO_ANSWER: u16 = 1;

/// The limits of the histogram, in nanoseconds.
#[must_use]
pub fn bounds_ns() -> [u64; BOUNDS_US.len()] {
    BOUNDS_US.map(|bound| bound * 1_000)
}

struct Cell {
    /// The status that claimed this cell; 0 while it is free.
    status: AtomicU32,
    classes: [AtomicU64; CLASSES],
    slow: AtomicU64,
    sum_ns: AtomicU64,
    buckets: [AtomicU64; BUCKETS],
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            status: AtomicU32::new(0),
            classes: Default::default(),
            slow: AtomicU64::new(0),
            sum_ns: AtomicU64::new(0),
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

/// The numbers of one route and status since the start of the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Total {
    pub method: Box<str>,
    /// Empty for requests that matched no route.
    pub route: Box<str>,
    /// The status, [`NO_ANSWER`] or [`OTHER_STATUS`].
    pub status: u16,
    pub classes: [u64; CLASSES],
    pub slow: u64,
    pub sum_ns: u64,
    pub buckets: Vec<u64>,
}

/// The cells of one route: one for each status, and one for the rest.
type Cells = [Cell; STATUSES + 1];

/// The first entries hold the requests without a route, one for each method;
/// then one for each route.
pub(crate) struct Tally {
    labels: Box<[(Box<str>, Box<str>)]>,
    cells: Box<[Cells]>,
}

/// The cell of this status. A free one is claimed; when all are taken, the last.
fn cell(cells: &Cells, status: u16) -> &Cell {
    let wanted = u32::from(status);
    for cell in &cells[..STATUSES] {
        match cell.status.compare_exchange(0, wanted, Relaxed, Relaxed) {
            Ok(_) => return cell,
            Err(held) if held == wanted => return cell,
            Err(_) => {}
        }
    }
    &cells[STATUSES]
}

impl Tally {
    pub(crate) fn new<'a>(routes: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        let labels: Box<[(Box<str>, Box<str>)]> = METHODS
            .iter()
            .map(|method| (*method, ""))
            .chain(routes)
            .map(|(method, path)| (method.into(), path.into()))
            .collect();
        let cells = labels.iter().map(|_| Cells::default()).collect();
        Self { labels, cells }
    }

    /// The path of a slot, `None` for the slot 0 of requests without a route.
    pub(crate) fn route(&self, slot: usize) -> Option<&str> {
        let at = slot.checked_sub(1)?;
        self.labels.get(METHODS.len() + at).map(|(_, route)| &**route)
    }

    /// `method` is a place in [`METHODS`]; `slot` is 0 without a route, else the
    /// number of the route plus one.
    pub(crate) fn add(
        &self,
        method: usize,
        slot: usize,
        status: Option<u16>,
        outcome: Outcome,
        duration: Duration,
        slow: bool,
    ) {
        let unmatched = if method < METHODS.len() { method } else { 0 };
        let at = slot.checked_sub(1).map_or(unmatched, |route| METHODS.len() + route);
        let Some(cells) = self.cells.get(at).or_else(|| self.cells.first()) else {
            return;
        };
        let status = status.filter(|_| outcome != Outcome::Cancelled);
        let class = status.map_or(4, |status| usize::from(status / 100).clamp(2, 5) - 2);
        let cell = cell(cells, status.unwrap_or(NO_ANSWER));
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        let micros = nanos.div_ceil(1_000);
        cell.classes[class].fetch_add(1, Relaxed);
        cell.buckets[BOUNDS_US.partition_point(|bound| *bound < micros)].fetch_add(1, Relaxed);
        cell.sum_ns.fetch_add(nanos, Relaxed);
        if slow {
            cell.slow.fetch_add(1, Relaxed);
        }
    }

    /// The routes and statuses that had a request.
    pub(crate) fn totals(&self) -> Vec<Total> {
        let mut totals = Vec::new();
        for ((method, route), cells) in self.labels.iter().zip(&self.cells) {
            for (at, cell) in cells.iter().enumerate() {
                let classes: [u64; CLASSES] = std::array::from_fn(|at| cell.classes[at].load(Relaxed));
                if classes.iter().all(|count| *count == 0) {
                    continue;
                }
                let status = match at {
                    STATUSES => OTHER_STATUS,
                    _ => u16::try_from(cell.status.load(Relaxed)).unwrap_or(OTHER_STATUS),
                };
                totals.push(Total {
                    method: method.clone(),
                    route: route.clone(),
                    status,
                    classes,
                    slow: cell.slow.load(Relaxed),
                    sum_ns: cell.sum_ns.load(Relaxed),
                    buckets: cell.buckets.iter().map(|bucket| bucket.load(Relaxed)).collect(),
                });
            }
        }
        totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_lands_in_the_bucket_of_its_limit_and_the_error_is_bounded() {
        let tally = Tally::new([("GET", "/a/{rest:*}")].into_iter());
        for (micros, at) in [(1, 0), (50, 0), (51, 1), (60_000_000, 39), (60_000_001, 40)] {
            let before = tally.totals().first().map_or(0, |total| total.buckets[at]);
            tally.add(1, 0, Some(200), Outcome::Completed, Duration::from_micros(micros), false);
            assert_eq!(tally.totals()[0].buckets[at], before + 1, "{micros} us");
        }
        // Between 100 us and 10 s no limit is more than 2.5 times the one before.
        assert!(BOUNDS_US[1..38].windows(2).all(|pair| pair[1] * 2 <= pair[0] * 5));
        assert_eq!(tally.route(0), None);
        assert_eq!(tally.route(1), Some("/a/{rest:*}"));
    }

    #[test]
    fn statuses_methods_and_unknown_slots_are_counted_in_bounded_cells() {
        let tally = Tally::new([("GET", "/a")].into_iter());
        let time = Duration::from_millis(2);
        tally.add(1, 0, Some(404), Outcome::Error, time, false);
        tally.add(99, 0, None, Outcome::Error, time, false);
        for status in 500..520 {
            tally.add(1, 1, Some(status), Outcome::Error, time, true);
        }
        tally.add(1, 1, Some(200), Outcome::Cancelled, time, false);
        let totals = tally.totals();
        let of = |route: &str| totals.iter().filter(|total| &*total.route == route).collect::<Vec<_>>();
        assert_eq!(of("").iter().map(|total| (&*total.method, total.status)).collect::<Vec<_>>(), [
            ("_OTHER", NO_ANSWER),
            ("GET", 404)
        ]);
        let route = of("/a");
        assert_eq!(route.len(), STATUSES + 1);
        assert_eq!((route[STATUSES].status, route[STATUSES].classes), (OTHER_STATUS, [0, 0, 0, 12, 1]));
        assert_eq!(route.iter().map(|total| total.slow).sum::<u64>(), 20);
    }
}
