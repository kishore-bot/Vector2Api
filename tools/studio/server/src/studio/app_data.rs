//! What Pulse said in the last 5 minutes, and the newest kept requests. All of
//! it is bounded, by time and by number.

use std::collections::VecDeque;

use v2_studio_format::{Pulse, RequestLine, SecondLine};

/// The time that the charts show.
pub const SECONDS: u64 = 300;
const MOST_POINTS: usize = 300;
const MOST_REQUESTS: usize = 200;
/// Each reload of `vector2 dev` is a new process.
const MOST_WORKERS: usize = 32;

/// Values over time. `None`: nothing was said then.
#[derive(Debug, Clone, Default)]
pub struct Series(VecDeque<(u64, Option<f64>)>);

impl Series {
    fn push(&mut self, at_ms: u64, value: Option<f64>) {
        self.0.push_back((at_ms, value));
        while self.0.len() > MOST_POINTS || self.0.front().is_some_and(|first| first.0 + SECONDS * 1000 < at_ms) {
            self.0.pop_front();
        }
    }

    pub fn points(&self) -> impl Iterator<Item = (u64, Option<f64>)> + '_ {
        self.0.iter().copied()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The highest of the time that is shown, which ends at `now_ms`.
    pub fn highest(&self, now_ms: u64) -> Option<f64> {
        let shown = self.0.iter().filter(|one| one.0 + SECONDS * 1000 >= now_ms);
        shown.filter_map(|one| one.1).reduce(f64::max)
    }
}

#[derive(Debug, Default)]
pub struct Worker {
    pub pid: u32,
    started_ms: u64,
    pub cpu: Series,
    pub memory: Series,
    last_ms: u64,
}

/// The sums of all workers.
#[derive(Debug, Default)]
pub struct Totals {
    pub cpu: Series,
    pub memory: Series,
    pub rate: Series,
    pub errors: Series,
    pub p95: Series,
    pub in_flight: Series,
}

#[derive(Debug, Default)]
pub struct AppData {
    pub workers: VecDeque<Worker>,
    pub totals: Totals,
    /// The last second, when it named a worker.
    pub second: Option<SecondLine>,
    pub heard_ms: u64,
    /// With a number for each, the newest last.
    pub requests: VecDeque<(u64, RequestLine)>,
    counted: u64,
}

impl AppData {
    /// Takes one line. Gives the workers that were not known before.
    pub fn take(&mut self, pulse: Pulse, now_ms: u64) -> Vec<u32> {
        if let Some(request) = pulse.request {
            if self.requests.len() == MOST_REQUESTS {
                self.requests.pop_front();
            }
            self.counted += 1;
            self.requests.push_back((self.counted, request));
        }
        let Some(second) = pulse.second.filter(|second| second.workers > 0) else {
            return Vec::new();
        };
        let mut new = Vec::new();
        for line in &second.per_worker {
            let same = |one: &Worker| one.pid == line.pid && one.started_ms == line.started_ms;
            let at = self.workers.iter().position(same).unwrap_or_else(|| {
                new.push(line.pid);
                if self.workers.len() == MOST_WORKERS {
                    self.workers.pop_front();
                }
                self.workers.push_back(Worker {
                    pid: line.pid,
                    started_ms: line.started_ms,
                    ..Worker::default()
                });
                self.workers.len() - 1
            });
            let worker = &mut self.workers[at];
            worker.cpu.push(now_ms, line.cpu_percent);
            worker.memory.push(now_ms, line.memory_bytes.map(|bytes| bytes as f64));
            worker.last_ms = now_ms;
        }
        self.workers.retain(|one| one.last_ms + SECONDS * 1000 >= now_ms);
        let totals = &mut self.totals;
        totals.cpu.push(now_ms, second.cpu_percent);
        totals.memory.push(now_ms, second.memory_bytes.map(|bytes| bytes as f64));
        totals.rate.push(now_ms, Some(second.per_second));
        totals.errors.push(now_ms, Some(second.errors as f64));
        totals.p95.push(now_ms, second.p95_ms);
        totals.in_flight.push(now_ms, second.in_flight.map(|count| count as f64));
        self.heard_ms = now_ms;
        self.second = Some(second);
        new
    }
}

#[cfg(test)]
mod tests {
    use v2_studio_format::{Pulse, RequestLine, SecondLine, WorkerLine};

    use super::{AppData, MOST_POINTS, MOST_REQUESTS, MOST_WORKERS};

    fn second(pid: u32) -> Pulse {
        let worker = WorkerLine { pid, cpu_percent: Some(10.0), memory_bytes: Some(1 << 20), ..WorkerLine::default() };
        let second = SecondLine { workers: 1, per_worker: vec![worker], ..SecondLine::default() };
        Pulse { format: 1, second: Some(second), request: None }
    }

    #[test]
    fn what_is_kept_has_limits_of_time_and_number() {
        let mut data = AppData::default();
        for at in 0..400 {
            data.take(second(1), at * 1000);
        }
        assert_eq!((data.workers.len(), data.workers[0].cpu.len()), (1, MOST_POINTS));
        assert_eq!(data.totals.cpu.len(), MOST_POINTS);
        assert_eq!(data.take(second(2), 400_000), [2], "a reload is a new worker");
        for pid in 3..100 {
            data.take(second(pid), 401_000);
        }
        assert_eq!(data.workers.len(), MOST_WORKERS);
        data.take(second(100), 900_000);
        assert_eq!(data.workers.len(), 1, "old workers leave after 5 minutes");
        for _ in 0..MOST_REQUESTS + 5 {
            data.take(Pulse { format: 1, request: Some(RequestLine::default()), second: None }, 0);
        }
        assert_eq!(data.requests.len(), MOST_REQUESTS);
    }
}
