//! What is known now. Only numbers that `vector2 pulse` measured are kept.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use v2_studio_format::{RequestLine, SecondLine};

use crate::read::{Line, Report, Route};

/// Kept requests, seconds of the rate and routes that are held.
pub(crate) const MOST_RECENT: usize = 100;
pub(crate) const MOST_RATES: usize = 120;
pub(crate) const MOST_ROUTES: usize = 500;
const MOST_SAID: usize = 5;
/// After this long without numbers the view says so.
pub(crate) const STALE: Duration = Duration::from_secs(5);

/// Sums of the seconds since the dashboard opened.
#[derive(Debug, Default)]
pub(crate) struct Sums {
    pub requests: u64,
    pub errors: u64,
    pub slow: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Model {
    pub app: String,
    pub second: Option<SecondLine>,
    pub heard: Option<Instant>,
    pub sums: Sums,
    pub rates: VecDeque<f64>,
    pub recent: VecDeque<RequestLine>,
    /// Slowest first. `None`: no answer yet.
    pub routes: Option<Vec<Route>>,
    pub routes_read: Option<Instant>,
    /// Why the last read of the routes gave none.
    pub routes_failed: Option<String>,
    /// What the engine and the command gave up, as they say it.
    pub lost: u64,
    pub missed: u64,
    /// Lines that this program did not take in time.
    pub dropped: u64,
    /// The last lines that are not numbers, and how many there were.
    pub said: VecDeque<String>,
    pub other: u64,
    pub newer: Option<u32>,
}

impl Model {
    pub(crate) fn take(&mut self, line: Line, now: Instant) {
        match line {
            Line::Newer(format) => self.newer = Some(format),
            Line::Other(text) => self.say(text),
            Line::Pulse(pulse) => {
                if let Some(request) = pulse.request {
                    if self.recent.len() == MOST_RECENT {
                        self.recent.pop_front();
                    }
                    self.recent.push_back(request);
                }
                if let Some(second) = pulse.second {
                    self.second(second, now);
                }
            }
        }
    }

    fn second(&mut self, second: SecondLine, now: Instant) {
        self.sums.requests = self.sums.requests.saturating_add(second.requests);
        self.sums.errors = self.sums.errors.saturating_add(second.errors);
        self.sums.slow = self.sums.slow.saturating_add(second.slow);
        // `lost` is a total of the workers, `missed` is new each time.
        self.lost = second.lost;
        self.missed = self.missed.saturating_add(second.missed);
        if second.workers > 0 {
            if self.rates.len() == MOST_RATES {
                self.rates.pop_front();
            }
            self.rates.push_back(second.per_second);
        }
        self.heard = Some(now);
        self.second = Some(second);
    }

    pub(crate) fn say(&mut self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        self.other = self.other.saturating_add(1);
        if self.said.len() == MOST_SAID {
            self.said.pop_front();
        }
        self.said.push_back(text);
    }

    pub(crate) fn routes(&mut self, answer: Result<Report, String>, now: Instant) {
        match answer {
            Ok(mut report) => {
                // Slowest first; a route without a time comes last.
                let time = |one: &Route| one.p95_ms.unwrap_or(-1.0);
                report.routes.sort_by(|a, b| time(b).total_cmp(&time(a)));
                report.routes.truncate(MOST_ROUTES);
                self.app = crate::clean::text(&report.app);
                self.routes = Some(report.routes);
                self.routes_read = Some(now);
                self.routes_failed = None;
            }
            Err(why) => self.routes_failed = Some(why),
        }
    }
}
