//! How many calls and streams of one user run at once, in this worker.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::wire::{BUSY, Fault};

/// The calls that are answered and the calls that are made to other agents are
/// counted apart: a call that is answered may itself ask another agent.
#[derive(Default)]
pub(crate) struct Calls {
    answered: Counter,
    asked: Counter,
}

impl Calls {
    /// A place for a call that this app answers.
    pub(crate) fn answering(&self, tenant: &str, user: &str, most: u32) -> Result<Place, Fault> {
        self.answered.enter(tenant, user, most)
    }

    /// A place for a call to another agent.
    pub(crate) fn asking(&self, tenant: &str, user: &str, most: u32) -> Result<Place, Fault> {
        self.asked.enter(tenant, user, most)
    }
}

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

#[cfg(test)]
mod tests {
    use super::Calls;

    #[test]
    fn a_call_that_is_answered_can_ask_another_agent() {
        let calls = Calls::default();
        let _answered = calls.answering("acme", "ann", 1).expect("a place");
        let asked = calls.asking("acme", "ann", 1).expect("a place of its own");
        assert!(calls.answering("acme", "ann", 1).is_err());
        assert!(calls.asking("acme", "ann", 1).is_err());
        drop(asked);
        assert!(calls.asking("acme", "ann", 1).is_ok());
    }
}
