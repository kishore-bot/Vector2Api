//! The current keys of one provider, shared by the network threads (they read) and
//! the refresh thread (it writes).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::error::Refusal;
use crate::fetch::Metadata;
use crate::keys::KeySet;

/// The shortest time between two loads that tokens ask for.
pub const MIN_FORCED_GAP: Duration = Duration::from_secs(30);

/// What one load brought.
#[derive(Debug)]
pub struct Loaded {
    pub keys: KeySet,
    /// The discovery document, when one was read.
    pub metadata: Option<Metadata>,
    pub at: Instant,
}

/// The keys of one provider.
pub struct KeyStore {
    current: RwLock<Option<Arc<Loaded>>>,
    /// Keys older than this are not used.
    max_age: Duration,
    wanted: AtomicBool,
    pub(crate) wake: Notify,
}

impl KeyStore {
    #[must_use]
    pub fn new(max_age: Duration) -> Self {
        Self { current: RwLock::new(None), max_age, wanted: AtomicBool::new(false), wake: Notify::new() }
    }

    /// Takes a new set in place of the old one.
    pub fn install(&self, keys: KeySet, metadata: Option<Metadata>, at: Instant) {
        let loaded = Arc::new(Loaded { keys, metadata, at });
        *self.current.write().unwrap_or_else(PoisonError::into_inner) = Some(loaded);
    }

    /// The keys that may be used at `now`. `Unavailable` when none were ever loaded
    /// or the last load is too old; then a load is asked for.
    ///
    /// # Errors
    /// Only `Unavailable`.
    pub fn current(&self, now: Instant) -> Result<Arc<Loaded>, Refusal> {
        let current = self.current.read().unwrap_or_else(PoisonError::into_inner).clone();
        match current {
            Some(loaded) if now.saturating_duration_since(loaded.at) < self.max_age => Ok(loaded),
            _ => {
                self.want();
                Err(Refusal::Unavailable)
            }
        }
    }

    /// Seconds for which the set of `loaded` may still be used.
    #[must_use]
    pub fn seconds_left(&self, loaded: &Loaded, now: Instant) -> u64 {
        self.max_age.saturating_sub(now.saturating_duration_since(loaded.at)).as_secs()
    }

    /// Asks for a load. Any number of calls make one request; the refresh thread
    /// keeps `MIN_FORCED_GAP` between loads that were asked for.
    pub fn want(&self) {
        // Read first, so that a flood of bad tokens writes no shared memory.
        if !self.wanted.load(Ordering::Relaxed) && !self.wanted.swap(true, Ordering::Relaxed) {
            self.wake.notify_one();
        }
    }

    /// Takes the pending wish.
    pub(crate) fn take_wanted(&self) -> bool {
        self.wanted.swap(false, Ordering::Relaxed)
    }

    pub(crate) fn is_wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }
}
