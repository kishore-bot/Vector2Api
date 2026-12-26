//! The pause before a run is tried again, and the random part of it.

use std::future::{ready, Future};
use std::hash::{BuildHasher, Hasher};
use std::collections::hash_map::RandomState;
use std::time::Duration;

/// How a pause is made. The database module gives one that uses its runtime.
pub trait Pause: Send + Sync + 'static {
    fn pause(&self, how_long: Duration) -> impl Future<Output = ()> + Send;
}

/// No pause at all. For tests and for drivers that do not block.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPause;

impl Pause for NoPause {
    fn pause(&self, _how_long: Duration) -> impl Future<Output = ()> + Send {
        ready(())
    }
}

/// The pause before retry number `attempt` (0 for the first retry): doubles each
/// time, with a random part up to the same length again.
#[must_use]
pub fn backoff(attempt: u32) -> Duration {
    let base = 5_u64 << attempt.min(6);
    let jitter = random() % base;
    Duration::from_millis(base + jitter)
}

/// A random number without a crate: the standard hasher is seeded at random.
fn random() -> u64 {
    RandomState::new().build_hasher().finish()
}
