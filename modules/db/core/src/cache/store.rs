//! The kept answers and the runs that are under way, behind one short lock. What
//! was not used longest goes first, found by its place in an ordered map: no
//! request walks over the answers.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::watch;

use crate::cache::{Cache, MOST_ONE};
use crate::datum::Datum;
use crate::reply::Out;

/// What an answer costs besides its own bytes and those of its key.
const EXTRA: usize = 256;

pub(super) type Seen = watch::Receiver<Option<Arc<Out>>>;

struct Kept {
    out: Arc<Out>,
    cost: usize,
    until: Instant,
    /// The numbers of its tables when its read began.
    stamp: u64,
    /// Its place in the order of use.
    used: u64,
    share: Option<Arc<[u8]>>,
}

#[derive(Default)]
struct Share {
    bytes: usize,
    used: BTreeSet<u64>,
}

struct Flight {
    id: u64,
    stamp: u64,
    seen: Seen,
}

#[derive(Default)]
pub(super) struct Store {
    kept: HashMap<Arc<[u8]>, Kept>,
    used: BTreeMap<u64, Arc<[u8]>>,
    shares: HashMap<Arc<[u8]>, Share>,
    flights: HashMap<Arc<[u8]>, Flight>,
    bytes: usize,
    clock: u64,
}

impl Store {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// Gives the removed answer back, so its caller frees it after the lock.
    fn remove(&mut self, key: &[u8]) -> Option<Arc<Out>> {
        let kept = self.kept.remove(key)?;
        self.used.remove(&kept.used);
        self.bytes -= kept.cost;
        if let Some(name) = &kept.share
            && let Some(share) = self.shares.get_mut(name)
        {
            share.bytes -= kept.cost;
            share.used.remove(&kept.used);
            if share.used.is_empty() {
                self.shares.remove(name);
            }
        }
        Some(kept.out)
    }

    fn get(&mut self, key: &[u8], stamp: u64, now: Instant) -> Option<Arc<Out>> {
        let kept = self.kept.get(key)?;
        if kept.stamp != stamp || kept.until <= now {
            self.remove(key);
            return None;
        }
        let used = self.tick();
        let kept = self.kept.get_mut(key)?;
        let before = std::mem::replace(&mut kept.used, used);
        let out = Arc::clone(&kept.out);
        if let Some(share) = kept.share.as_ref().and_then(|name| self.shares.get_mut(name)) {
            share.used.remove(&before);
            share.used.insert(used);
        }
        if let Some(name) = self.used.remove(&before) {
            self.used.insert(used, name);
        }
        Some(out)
    }

    /// The oldest answer of one share, or of all.
    fn oldest(&self, share: Option<&[u8]>) -> Option<Arc<[u8]>> {
        let used = match share {
            Some(name) => self.shares.get(name)?.used.first()?,
            None => self.used.keys().next()?,
        };
        self.used.get(used).cloned()
    }
}

/// What a call finds under its key.
pub(super) enum Found {
    Kept(Arc<Out>),
    /// An equal call runs and began after the last write: wait for its answer.
    Wait(Seen),
    Run(Lead),
}

/// The one that runs for the calls that wait. Dropped without an answer, the
/// waiters see the channel close and each runs for itself.
pub(super) struct Lead {
    cache: Arc<Cache>,
    key: Arc<[u8]>,
    stamp: u64,
    /// None for a call that runs beside another one.
    flight: Option<(u64, watch::Sender<Option<Arc<Out>>>)>,
}

impl Lead {
    /// A run that nobody waits for.
    pub(super) fn alone(cache: &Arc<Cache>, key: Arc<[u8]>, stamp: u64) -> Self {
        Self { cache: Arc::clone(cache), key, stamp, flight: None }
    }

    /// The stamp as it is now, before the database is read: what the shared
    /// server said may have moved a table since the call began.
    pub(super) fn restamp(&mut self, stamp: Option<u64>) {
        if let Some(stamp) = stamp {
            self.stamp = stamp;
        }
    }

    /// Gives the answer to the waiters and keeps it, unless a table moved since
    /// `stamp` (`still` is the stamp now) or it is over a limit.
    pub(super) fn answered(self, out: &Out, share: Option<Vec<u8>>, until: Instant, still: Option<u64>) {
        let keeps = still == Some(self.stamp);
        let shares = self.flight.as_ref().is_some_and(|(_, sender)| sender.receiver_count() > 1);
        if !keeps && !shares {
            return;
        }
        let share: Option<Arc<[u8]>> = share.map(Arc::from);
        let limit = self.cache.budget.min(MOST_ONE);
        // A tenant has a quarter at most. An app without tenants has the whole.
        let limit = if share.is_some() { limit.min(self.cache.budget / 4) } else { limit };
        let cost = self.key.len() + EXTRA + share.as_ref().map_or(0, |name| name.len());
        let size = size(out, limit.saturating_sub(cost));
        if !shares && size.is_none() {
            return;
        }
        // The copy is made before the lock.
        let out = Arc::new(out.clone());
        if let Some((_, sender)) = &self.flight {
            sender.send_replace(Some(Arc::clone(&out)));
        }
        if let (true, Some(size)) = (keeps, size) {
            self.insert(out, share, cost + size, until);
        }
    }

    fn insert(&self, out: Arc<Out>, share: Option<Arc<[u8]>>, cost: usize, until: Instant) {
        let mut gone = Vec::new();
        {
            let mut store = self.cache.store();
            gone.extend(store.remove(&self.key));
            if let Some(name) = &share {
                let most = self.cache.budget / 4;
                while store.shares.get(name).is_some_and(|share| share.bytes + cost > most) {
                    let Some(key) = store.oldest(Some(name)) else { break };
                    gone.extend(store.remove(&key));
                }
            }
            while store.bytes + cost > self.cache.budget {
                let Some(key) = store.oldest(None) else { break };
                gone.extend(store.remove(&key));
            }
            let used = store.tick();
            store.bytes += cost;
            if let Some(name) = &share {
                let held = store.shares.entry(Arc::clone(name)).or_default();
                held.bytes += cost;
                held.used.insert(used);
            }
            store.used.insert(used, Arc::clone(&self.key));
            store.kept.insert(Arc::clone(&self.key), Kept { out, cost, until, stamp: self.stamp, used, share });
        }
        drop(gone);
    }
}

impl Drop for Lead {
    fn drop(&mut self) {
        let Some((id, _)) = &self.flight else { return };
        let mut store = self.cache.store();
        // A later call may have started a newer run under the same key.
        if store.flights.get(&self.key).is_some_and(|flight| flight.id == *id) {
            store.flights.remove(&self.key);
        }
    }
}

impl Cache {
    pub(super) fn find(self: &Arc<Self>, key: &Arc<[u8]>, stamp: u64, now: Instant) -> Found {
        let mut store = self.store();
        if let Some(out) = store.get(key, stamp, now) {
            return Found::Kept(out);
        }
        // An equal stamp: no write ended between the start of that run and now.
        if let Some(flight) = store.flights.get(key)
            && flight.stamp == stamp
        {
            return Found::Wait(flight.seen.clone());
        }
        let id = store.tick();
        let (sender, seen) = watch::channel(None);
        store.flights.insert(Arc::clone(key), Flight { id, stamp, seen });
        Found::Run(Lead { cache: Arc::clone(self), key: Arc::clone(key), stamp, flight: Some((id, sender)) })
    }
}

/// The bytes of an answer, or None when they are more than `left`.
fn size(out: &Out, left: usize) -> Option<usize> {
    fn take(left: &mut usize, bytes: usize) -> Option<()> {
        *left = left.checked_sub(bytes)?;
        Some(())
    }
    fn datum(value: &Datum, left: &mut usize) -> Option<()> {
        take(left, size_of::<Datum>())?;
        match value {
            Datum::Null | Datum::Bool(_) | Datum::Int(_) | Datum::Float(_) | Datum::Time(_) | Datum::Duration(_) => Some(()),
            Datum::Text(text) => take(left, text.len()),
            Datum::Bytes(bytes) => take(left, bytes.len()),
            Datum::List(items) => items.iter().try_for_each(|item| datum(item, left)),
        }
    }
    let mut rest = left;
    match out {
        Out::Json(bytes) => take(&mut rest, bytes.len())?,
        Out::Cells(value) => datum(value, &mut rest)?,
    }
    Some(left - rest)
}

#[cfg(test)]
mod tests;
