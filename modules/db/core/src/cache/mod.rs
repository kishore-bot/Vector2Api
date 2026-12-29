//! The answers of `@cached`, kept in the memory of one worker, for one database
//! entry. A `@db` answer depends on its arguments, the tenant and the rule sets
//! of `only`; the key holds all of them ([`key`]).
//!
//! Nothing here is told what a write changed in detail. Each table has a number
//! ([`tables`]) that every write moves, and an answer is good only while the
//! numbers of the tables it was read from did not move.

mod key;
mod refuse;
mod remote;
mod run;
mod send;
mod sets;
mod store;
mod tables;
mod wire;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

pub(crate) use remote::Shared;
pub(crate) use sets::PlanTables;
pub(crate) use tables::{Set, Writes};

use store::Store;
use tables::Tables;

/// `[db] cache_bytes` when the entry does not name it.
pub const DEFAULT_BYTES: usize = 64 << 20;
/// The most bytes of one kept answer, its key included.
pub const MOST_ONE: usize = 1 << 20;
/// The longest `seconds` of `@cached`.
pub const MOST_SECONDS: u32 = 86_400;
/// The most that `cache_bytes` may name.
const MOST_BYTES: u64 = 1 << 32;

/// What `@cached` says about one plan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Keep {
    pub seconds: u32,
    /// Plan numbers are local to one owner; the store is shared by all of them.
    pub id: u64,
}

/// The cache of one database entry: the owners of the entry share it.
pub(crate) struct Cache {
    budget: usize,
    /// How long a write whose end is not known may still reach the database.
    unsure: Duration,
    born: Instant,
    ids: AtomicU64,
    tables: Tables,
    store: Mutex<Store>,
    /// The second level, `[cache]`. None for an app without it.
    remote: OnceLock<remote::Remote>,
}

impl Cache {
    pub(crate) fn new(budget: usize, unsure: Duration) -> Arc<Self> {
        Arc::new(Self {
            budget,
            unsure,
            born: Instant::now(),
            ids: AtomicU64::new(0),
            tables: Tables::default(),
            store: Mutex::new(Store::default()),
            remote: OnceLock::new(),
        })
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed)
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `cache_bytes` of a settings entry; None gives the default.
///
/// # Errors
/// The text is not a whole number in the range. It says what to write.
pub fn budget(text: Option<&str>) -> Result<usize, String> {
    let Some(text) = text else { return Ok(DEFAULT_BYTES) };
    text.parse::<u64>()
        .ok()
        .filter(|bytes| *bytes <= MOST_BYTES)
        .and_then(|bytes| usize::try_from(bytes).ok())
        .ok_or_else(|| format!("cache_bytes = {text} is not a whole number from 0 to {MOST_BYTES}; 0 switches @cached off"))
}

/// `cache_bytes` among the pairs of one settings entry, for a [`crate::Backend`].
#[must_use]
pub fn setting(pairs: &[(String, String)]) -> Option<String> {
    pairs.iter().find(|(key, _)| key == "cache_bytes").map(|(_, value)| value.clone())
}
