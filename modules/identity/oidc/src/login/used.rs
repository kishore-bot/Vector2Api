//! The `state` values that were answered already, until they expire. One list in
//! each worker: across workers the provider's one-time code is what holds.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

const MAX_USED: usize = 10_000;

#[derive(Default)]
pub(crate) struct Used(Mutex<HashMap<String, u64>>);

impl Used {
    /// Marks `state`. `false`: it was used before, or the list is full.
    pub(crate) fn take(&self, state: &str, until: u64, now: u64) -> bool {
        let mut used = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if used.len() >= MAX_USED {
            used.retain(|_, until| *until > now);
        }
        if used.len() >= MAX_USED || used.contains_key(state) {
            return false;
        }
        used.insert(state.to_owned(), until);
        true
    }
}
