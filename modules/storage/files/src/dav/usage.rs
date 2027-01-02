//! The bytes a tenant keeps, kept for a few seconds so that a run of writes does
//! not list the storage each time. Own writes are added; a delete forgets it.
//! What uploads write now, and no list shows yet, is counted beside it.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// How long a counted sum is used, in seconds.
const FRESH: u64 = 5;
const MOST_TENANTS: usize = 10_000;

#[derive(Default)]
struct Kept {
    /// The sum, and when it was counted.
    sums: HashMap<String, (u64, u64)>,
    /// Tenants whose storage is listed now: how many lists run, and the bytes that
    /// were stored since the first of them began.
    listing: HashMap<String, (usize, u64)>,
}

#[derive(Default)]
pub(crate) struct Usage(Mutex<Kept>);

impl Usage {
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn get(&self, tenant: &str, now: u64) -> Option<u64> {
        self.kept().sums.get(tenant).filter(|(_, at)| now < at.saturating_add(FRESH)).map(|(used, _)| *used)
    }

    /// Call it before the storage is listed: a list may miss a file that is stored
    /// while it runs.
    pub(crate) fn list<'a>(&'a self, tenant: &'a str) -> Listing<'a> {
        let mut kept = self.kept();
        let (lists, stored) = kept.listing.entry(tenant.to_owned()).or_default();
        *lists += 1;
        Listing { usage: self, tenant, before: *stored }
    }

    pub(crate) fn add(&self, tenant: &str, bytes: u64) {
        let mut kept = self.kept();
        if let Some((used, _)) = kept.sums.get_mut(tenant) {
            *used = used.saturating_add(bytes);
        }
        if let Some((_, stored)) = kept.listing.get_mut(tenant) {
            *stored = stored.saturating_add(bytes);
        }
    }

    pub(crate) fn forget(&self, tenant: &str) {
        self.kept().sums.remove(tenant);
    }
}

/// A list of the storage that runs. Dropped, it no longer counts.
pub(crate) struct Listing<'a> {
    usage: &'a Usage,
    tenant: &'a str,
    before: u64,
}

impl Listing<'_> {
    /// Keeps the sum that the list gave, with what was stored while it ran. The list
    /// may have seen that too: then it is too much for a few seconds, never too little.
    pub(crate) fn counted(self, listed: u64, now: u64) -> u64 {
        let mut kept = self.usage.kept();
        let stored = kept.listing.get(self.tenant).map_or(0, |(_, stored)| stored.saturating_sub(self.before));
        let used = listed.saturating_add(stored);
        if kept.sums.len() >= MOST_TENANTS {
            kept.sums.clear();
        }
        kept.sums.insert(self.tenant.to_owned(), (used, now));
        used
    }
}

impl Drop for Listing<'_> {
    fn drop(&mut self) {
        let mut kept = self.usage.kept();
        if let Some((lists, _)) = kept.listing.get_mut(self.tenant) {
            *lists -= 1;
            if *lists == 0 {
                kept.listing.remove(self.tenant);
            }
        }
    }
}

/// The bytes that the uploads of each tenant add and have not stored yet.
#[derive(Default)]
pub(crate) struct Flying(Mutex<HashMap<String, u64>>);

impl Flying {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn of(&self, tenant: &str) -> u64 {
        self.map().get(tenant).copied().unwrap_or(0)
    }

    /// The bytes of one upload, none yet. Dropped, however the upload ends, they
    /// are free again.
    pub(crate) fn begin<'a>(&'a self, tenant: &'a str) -> Flight<'a> {
        Flight { flying: self, tenant, held: 0 }
    }
}

pub(crate) struct Flight<'a> {
    flying: &'a Flying,
    tenant: &'a str,
    held: u64,
}

impl Flight<'_> {
    /// This upload adds `bytes` now. A tenant has an entry only while it sends.
    pub(crate) fn holds(&mut self, bytes: u64) {
        let mut map = self.flying.map();
        let total = map.get(self.tenant).copied().unwrap_or(0);
        let total = total.saturating_sub(self.held).saturating_add(bytes);
        if total == 0 {
            map.remove(self.tenant);
        } else {
            map.insert(self.tenant.to_owned(), total);
        }
        self.held = bytes;
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.holds(0);
    }
}
