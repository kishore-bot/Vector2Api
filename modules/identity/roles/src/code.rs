//! What the code declares. The engine gives it; a stored role can never change it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// The permission for changing and reading stored roles.
pub(crate) const MANAGE: &str = "access:manage";
/// The most permissions of one stored role.
pub(crate) const MOST_PERMISSIONS: usize = 1024;

#[derive(Clone, Debug, Default)]
pub(crate) struct Code {
    pub refresh: Duration,
    /// The roles of the code: name to permissions.
    pub roles: BTreeMap<String, BTreeSet<String>>,
    /// Every permission of the code.
    pub known: BTreeSet<String>,
}

impl Code {
    /// A name that a stored role must not have.
    pub(crate) fn taken(&self, name: &str) -> bool {
        self.roles.contains_key(name) || self.known.contains(name)
    }

    /// The roles of the code that may manage.
    pub(crate) fn admin_roles(&self) -> Vec<String> {
        let admins = self.roles.iter().filter(|(_, permissions)| permissions.contains(MANAGE));
        admins.map(|(name, _)| name.clone()).collect()
    }
}
