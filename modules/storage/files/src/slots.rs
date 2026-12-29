//! A limit of bodies that one user or tenant sends at the same moment, so that
//! slow senders cannot take every call of the module. A slot is given back when
//! it is dropped. It counts in one process.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

pub(crate) struct Slots {
    most: usize,
    taken: Mutex<HashMap<String, usize>>,
}

pub(crate) struct Slot<'a> {
    slots: &'a Slots,
    name: String,
}

impl Slots {
    pub(crate) fn new(most: usize) -> Self {
        Self { most, taken: Mutex::default() }
    }

    /// A slot of `name`, or `None` when it holds the most already.
    pub(crate) fn take(&self, name: &str) -> Option<Slot<'_>> {
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let held = taken.entry(name.to_owned()).or_default();
        if *held >= self.most {
            return None;
        }
        *held += 1;
        Some(Slot { slots: self, name: name.to_owned() })
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut taken = self.slots.taken.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = taken.get_mut(&self.name) {
            *held -= 1;
            if *held == 0 {
                taken.remove(&self.name);
            }
        }
    }
}
