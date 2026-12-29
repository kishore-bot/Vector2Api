//! Who a run acts for, and for whom a tool runs at this moment.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use v2_sdk::Val;

/// Who the run acts for: the caller of the request that runs it now.
#[derive(Clone, Debug)]
pub(crate) struct Who {
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) handle: i64,
    pub(crate) permissions: Vec<String>,
    /// A limited credential, such as an API key.
    pub(crate) limited: bool,
    /// The caller cell, for the other modules.
    pub(crate) cell: Val,
}

impl Who {
    pub(crate) fn may(&self, permission: Option<&str>) -> bool {
        permission.is_none_or(|name| self.permissions.iter().any(|one| one == name))
    }
}

/// The users for whom a tool runs now. No yes is taken for them: an agent must not
/// approve a run of its user from inside a tool.
#[derive(Default)]
pub(crate) struct Busy {
    users: Mutex<HashMap<(String, String), u32>>,
}

pub(crate) struct Held<'a> {
    busy: &'a Busy,
    user: (String, String),
}

impl Busy {
    pub(crate) fn enter(&self, who: &Who) -> Held<'_> {
        let user = (who.tenant.clone(), who.user.clone());
        *self.users.lock().unwrap_or_else(PoisonError::into_inner).entry(user.clone()).or_default() += 1;
        Held { busy: self, user }
    }

    pub(crate) fn has(&self, who: &Who) -> bool {
        let users = self.users.lock().unwrap_or_else(PoisonError::into_inner);
        users.contains_key(&(who.tenant.clone(), who.user.clone()))
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let mut users = self.busy.users.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = users.get_mut(&self.user) {
            *count -= 1;
            if *count == 0 {
                users.remove(&self.user);
            }
        }
    }
}
