//! The bytes a tenant keeps, kept for a few seconds so that a run of writes does
//! not list the storage each time. Own writes are added; a delete forgets it.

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
