//! How many calls and streams of one user run at once, in this worker.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::wire::{BUSY, Fault};

#[derive(Default)]
pub(crate) struct Counter {
    users: Arc<Mutex<HashMap<(String, String), u32>>>,
}

/// One place. It is free again when this is dropped.
pub(crate) struct Place {
    users: Arc<Mutex<HashMap<(String, String), u32>>>,
    user: (String, String),
}

impl Counter {
    pub(crate) fn enter(&self, tenant: &str, user: &str, most: u32) -> Result<Place, Fault> {
        let user = (tenant.to_owned(), user.to_owned());
        let mut users = self.users.lock().unwrap_or_else(PoisonError::into_inner);
        let count = users.entry(user.clone()).or_default();
        if *count >= most {
            return Err(BUSY);
        }
        *count += 1;
        Ok(Place { users: self.users.clone(), user })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut users = self.users.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = users.get_mut(&self.user) {
            *count -= 1;
            if *count == 0 {
                users.remove(&self.user);
            }
        }
    }
}
