//! The bytes that each tenant writes at this moment. Storage counts a part only
//! when it is there, so parts of the same moment would not see each other and pass
//! the quota together. It counts in one process.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

static FLYING: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// A part on its way, until it is dropped.
pub(crate) struct Flight {
    tenant: String,
    size: u64,
}

impl Flight {
    /// The part, and the bytes of the tenant that fly now into `storage`, with it. Ask storage for its
    /// sum AFTER this: a part that lands in between is then counted twice, never not at all.
    pub(crate) fn begin<S>(storage: &S, tenant: &str, size: u64) -> (Self, u64) {
        // Two storages of one process have sums of their own.
        let tenant = format!("{:p}\n{tenant}", std::ptr::from_ref(storage));
        let mut all = FLYING.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = all.get_or_insert_default().entry(tenant.clone()).or_default();
        *bytes = bytes.saturating_add(size);
        (Self { tenant, size }, *bytes)
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        let mut all = FLYING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(all) = all.as_mut()
            && let Some(bytes) = all.get_mut(&self.tenant)
        {
            *bytes = bytes.saturating_sub(self.size);
            if *bytes == 0 {
                all.remove(&self.tenant);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FLYING, Flight};

    #[test]
    fn parts_of_one_tenant_add_up_and_nothing_stays_behind() {
        let storage = 0u8;
        let begin = |tenant, size| Flight::begin(&storage, tenant, size);
        let (one, first) = begin("flying-test", 5);
        let (two, both) = begin("flying-test", 7);
        let (other, alone) = begin("flying-other", 1);
        assert_eq!((first, both, alone), (5, 12, 1));
        drop(one);
        let (three, now) = begin("flying-test", 1);
        assert_eq!(now, 8);
        drop((two, three, other));
        let all = FLYING.lock().expect("a lock");
        assert!(all.as_ref().is_none_or(|all| !all.keys().any(|name| name.contains("\nflying-"))));
    }
}
