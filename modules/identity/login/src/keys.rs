//! The API keys in memory, so that `identity.verify/1` answers at once. The table
//! is built beside the old one and swapped in; a table that was not renewed for
//! 10 seconds judges no key.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::store::{Store, StoreError};

/// How often the table is renewed, and how long it counts.
pub(crate) const RENEW: Duration = Duration::from_secs(5);
pub(crate) const STALE: Duration = Duration::from_secs(10);
const PART: i64 = 500;
/// More keys than this in one app are left out, and the log says so.
const MOST: usize = 100_000;

pub(crate) struct Entry {
    pub(crate) tenant: String,
    pub(crate) user: String,
    /// What the owner may do now.
    pub(crate) permissions: Vec<String>,
    /// What the key may do, at most.
    pub(crate) cap: Vec<String>,
    /// Seconds since 1970. 0: it does not expire.
    pub(crate) expires: i64,
}

struct Snapshot {
    keys: HashMap<String, Arc<Entry>>,
    read: Instant,
}

#[derive(Default)]
pub(crate) struct KeyTable {
    now: RwLock<Option<Arc<Snapshot>>>,
    /// One renewal at a time: an older read must not end after a newer one and
    /// bring a removed key back.
    reading: Mutex<()>,
}

/// The table is missing or too old, so no key can be judged: a 503, not a 401.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stale;

impl KeyTable {
    /// The entry of the key with this hash, and how long the table still counts.
    pub(crate) fn find(&self, digest: &str, at: Instant) -> Result<Option<(Arc<Entry>, Duration)>, Stale> {
        let table = self.now.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or(Stale)?;
        let left = STALE.checked_sub(at.saturating_duration_since(table.read)).filter(|l| !l.is_zero());
        let left = left.ok_or(Stale)?;
        Ok(table.keys.get(digest).map(|entry| (Arc::clone(entry), left)))
    }

    /// `read` is the time at which the reading began.
    pub(crate) fn swap(&self, keys: HashMap<String, Arc<Entry>>, read: Instant) {
        let next = Some(Arc::new(Snapshot { keys, read }));
        *self.now.write().unwrap_or_else(PoisonError::into_inner) = next;
    }

    /// Reads all keys and their owners. Gives whether keys were left out.
    pub(crate) async fn renew(&self, store: &dyn Store) -> Result<bool, StoreError> {
        let _one = self.reading.lock().await;
        let began = Instant::now();
        let mut keys = HashMap::new();
        let mut after = String::new();
        let mut cut = false;
        loop {
            let part = store.keys_after(&after, PART).await?;
            let mut owners: Vec<String> = part.iter().map(|key| key.user.clone()).collect();
            owners.sort();
            owners.dedup();
            let owners: HashMap<_, _> = match owners.is_empty() {
                true => HashMap::new(),
                false => store.accounts(&owners).await?.into_iter().map(|a| (a.id.clone(), a)).collect(),
            };
            for key in &part {
                // A key without its owner, of one who is off or moved, is left out.
                let Some(owner) = owners.get(&key.user).filter(|a| a.active() && a.tenant == key.tenant) else {
                    continue;
                };
                let entry = Entry {
                    tenant: owner.tenant.clone(),
                    user: owner.id.clone(),
                    permissions: owner.permissions.clone(),
                    cap: key.cap.clone(),
                    expires: key.expires,
                };
                keys.insert(key.digest.clone(), Arc::new(entry));
            }
            match part.last() {
                Some(last) if part.len() as i64 == PART => after.clone_from(&last.id),
                _ => break,
            }
            if keys.len() >= MOST {
                cut = true;
                break;
            }
        }
        self.swap(keys, began);
        Ok(cut)
    }
}
