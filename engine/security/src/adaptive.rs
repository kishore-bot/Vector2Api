//! A gate that opens and closes with the latency of its route.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Bounds and latency goal of a route's worker-local adaptive gate.
#[derive(Clone, Copy, Debug)]
pub struct AdaptiveLimit {
    minimum: u16,
    maximum: u16,
    target: Duration,
}

impl AdaptiveLimit {
    /// The gate starts at `minimum`, with `target` measured around handler work.
    pub fn new(minimum: u16, maximum: u16, target: Duration) -> Option<Self> {
        (minimum > 0 && minimum <= maximum && !target.is_zero()).then_some(Self {
            minimum,
            maximum,
            target,
        })
    }
}

const USED_BITS: u32 = 16;
const USED_MASK: u32 = u16::MAX as u32;
const SAMPLE_COUNT: u32 = 8;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub struct Adaptive {
    config: AdaptiveLimit,
    // Limit and active permits change together. A shrink below current use
    // lets those requests finish and refuses new work until enough have left.
    state: AtomicU32,
    saturated: AtomicBool,
    samples: Mutex<Samples>,
}

#[derive(Debug)]
struct Samples {
    since: Instant,
    count: u32,
    slow: u32,
}

impl Adaptive {
    pub fn new(config: AdaptiveLimit) -> Arc<Self> {
        Arc::new(Self {
            config,
            state: AtomicU32::new(u32::from(config.minimum) << USED_BITS),
            saturated: AtomicBool::new(false),
            samples: Mutex::new(Samples {
                since: Instant::now(),
                count: 0,
                slow: 0,
            }),
        })
    }

    pub fn enter(self: &Arc<Self>) -> Option<AdaptivePermit> {
        let entered = self.state.try_update(Relaxed, Relaxed, |state| {
            ((state & USED_MASK) < (state >> USED_BITS)).then(|| state + 1)
        });
        if entered.is_err() {
            self.saturated.store(true, Relaxed);
            return None;
        }
        Some(AdaptivePermit(self.clone()))
    }

    pub fn sample(self: &Arc<Self>) -> LatencySample {
        LatencySample {
            gate: self.clone(),
            start: Instant::now(),
            answered: false,
            body: None,
        }
    }

    fn observe(&self, elapsed: Duration, now: Instant) {
        let Ok(mut samples) = self.samples.lock() else {
            return;
        };
        samples.count = samples.count.saturating_add(1);
        samples.slow = samples
            .slow
            .saturating_add(u32::from(elapsed >= self.config.target));
        if now.duration_since(samples.since) >= SAMPLE_INTERVAL && samples.count >= SAMPLE_COUNT {
            let saturated = self.saturated.swap(false, Relaxed);
            let _ = self.state.try_update(Relaxed, Relaxed, |state| {
                let current = state >> USED_BITS;
                let next = if samples.slow >= samples.count.div_ceil(4) {
                    (current - (current / 4).max(1)).max(u32::from(self.config.minimum))
                } else if samples.slow == 0 && saturated {
                    (current + 1).min(u32::from(self.config.maximum))
                } else {
                    return None;
                };
                Some((next << USED_BITS) | (state & USED_MASK))
            });
            *samples = Samples {
                since: now,
                count: 0,
                slow: 0,
            };
        }
    }
}

/// A place reserved until the transport finishes sending the answer or cancels it.
#[derive(Debug)]
pub struct AdaptivePermit(Arc<Adaptive>);

impl Drop for AdaptivePermit {
    fn drop(&mut self) {
        self.0.state.fetch_sub(1, Relaxed);
    }
}

pub struct LatencySample {
    gate: Arc<Adaptive>,
    start: Instant,
    answered: bool,
    /// Set for a route that reads its body while it runs.
    body: Option<BodyArrival>,
}

/// Says when a body that is read in pieces has fully arrived.
#[derive(Clone, Debug, Default)]
pub struct BodyArrival(Arc<OnceLock<Instant>>);

impl BodyArrival {
    pub fn arrived(&self) {
        let _ = self.0.set(Instant::now());
    }
}

impl LatencySample {
    /// The clock starts when the body has arrived, so a slow client is not slow
    /// work. Without that moment there is no sample.
    pub fn after_body(&mut self) -> BodyArrival {
        self.body.get_or_insert_default().clone()
    }

    fn since(&self) -> Option<Instant> {
        match &self.body {
            None => Some(self.start),
            Some(body) => body.0.get().copied(),
        }
    }

    pub fn answered(mut self, success: bool) {
        self.answered = true;
        let Some(start) = self.since() else { return };
        let now = Instant::now();
        let elapsed = now - start;
        if success || elapsed >= self.gate.config.target {
            self.gate.observe(elapsed, now);
        }
    }
}

impl Drop for LatencySample {
    fn drop(&mut self) {
        let Some(start) = self.since() else { return };
        let now = Instant::now();
        let elapsed = now - start;
        if !self.answered && elapsed >= self.gate.config.target {
            self.gate.observe(elapsed, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_maximum_full_gate_refuses_without_overflowing() {
        let config = AdaptiveLimit::new(u16::MAX, u16::MAX, Duration::from_millis(1)).unwrap();
        let gate = Adaptive::new(config);
        gate.state.store(u32::MAX - 1, Relaxed);
        let last = gate.enter().unwrap();
        assert!(gate.enter().is_none());
        drop(last);
        assert!(gate.enter().is_some());
    }

    #[test]
    fn adaptive_grows_under_fast_pressure_and_shrinks_without_revoking_work() {
        let target = Duration::from_millis(20);
        let gate = Adaptive::new(AdaptiveLimit::new(2, 3, target).unwrap());
        let count = || gate.state.load(Relaxed) >> USED_BITS;
        let first = gate.enter().unwrap();
        let second = gate.enter().unwrap();
        let epoch = gate.samples.lock().unwrap().since;
        let fast = Duration::from_millis(10);
        let window = |now, elapsed| {
            for _ in 0..SAMPLE_COUNT {
                gate.observe(elapsed, now);
            }
        };

        window(epoch + SAMPLE_INTERVAL, fast);
        assert_eq!(count(), 2);
        assert!(gate.enter().is_none());
        window(epoch + 2 * SAMPLE_INTERVAL, fast);
        assert_eq!(count(), 3);

        let third = gate.enter().unwrap();
        assert!(gate.enter().is_none());
        window(epoch + 3 * SAMPLE_INTERVAL, fast);
        assert_eq!(count(), 3);
        window(epoch + 4 * SAMPLE_INTERVAL, target);
        assert_eq!(count(), 2);
        assert!(gate.enter().is_none());
        drop(third);
        assert!(gate.enter().is_none());
        drop(second);
        assert!(gate.enter().is_some());
        drop(first);
        window(epoch + 5 * SAMPLE_INTERVAL, target);
        assert_eq!(count(), 2);
    }
}
