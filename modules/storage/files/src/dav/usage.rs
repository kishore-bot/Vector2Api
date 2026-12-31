//! The bytes a tenant keeps, kept for a few seconds so that a run of writes does
//! not list the storage each time. Own writes are added; a delete forgets it.
//! What uploads write now, and no list shows yet, is counted beside it.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// How long a counted sum is used, in seconds.
const FRESH: u64 = 5;
const MOST_TENANTS: usize = 10_000;

#[derive(Default)]
pub(crate) struct Usage(Mutex<HashMap<String, (u64, u64)>>);

impl Usage {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, (u64, u64)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn get(&self, tenant: &str, now: u64) -> Option<u64> {
        self.map().get(tenant).filter(|(_, at)| now < at.saturating_add(FRESH)).map(|(used, _)| *used)
    }

    pub(crate) fn counted(&self, tenant: &str, used: u64, now: u64) {
        let mut map = self.map();
        if map.len() >= MOST_TENANTS {
            map.clear();
        }
        map.insert(tenant.to_owned(), (used, now));
    }

    pub(crate) fn add(&self, tenant: &str, bytes: u64) {
        if let Some((used, _)) = self.map().get_mut(tenant) {
            *used = used.saturating_add(bytes);
        }
    }

    pub(crate) fn forget(&self, tenant: &str) {
        self.map().remove(tenant);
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
