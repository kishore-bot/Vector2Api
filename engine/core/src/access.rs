//! What the roles of a caller allow. The application fills the table and
//! replaces it when roles change. It is read before a request reaches a handler.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use crate::error::Error;

type Names = Arc<[Box<str>]>;

/// What one verified caller may do in one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// The names in the token, then everything that the caller's roles add.
    pub permissions: Vec<Box<str>>,
    /// How many of them come from the token.
    pub claimed: usize,
}

impl Access {
    pub fn permits(&self, permission: &str) -> bool {
        self.permissions.iter().any(|name| **name == *permission)
    }

    /// What a token says, without any roles.
    pub(crate) fn of_names(claimed: &[String]) -> Self {
        Self {
            permissions: claimed.iter().map(|name| name.as_str().into()).collect(),
            claimed: claimed.len(),
        }
    }

    /// Keeps only the names that are in `cap` too.
    pub(crate) fn capped(mut self, cap: &[String]) -> Self {
        self.permissions
            .retain(|name| cap.iter().any(|allowed| **allowed == **name));
        self.claimed = 0;
        self
    }
}

/// One complete set of roles.
#[derive(Default)]
pub struct Roles {
    /// Role name to permissions, for role names inside a token.
    named: HashMap<Box<str>, Names>,
    /// Tenant, then user, to the permissions of their stored roles.
    members: HashMap<Box<str>, HashMap<Box<str>, Names>>,
}

impl Roles {
    pub fn name(&mut self, role: &str, permissions: &[String]) {
        self.named.insert(role.into(), names(permissions));
    }

    /// Several members can share one list.
    pub fn member(&mut self, tenant: &str, user: &str, permissions: Names) {
        let users = self.members.entry(tenant.into()).or_default();
        users.insert(user.into(), permissions);
    }
}

pub fn names(permissions: &[String]) -> Names {
    permissions
        .iter()
        .map(|name| name.as_str().into())
        .collect()
}

struct State {
    roles: Roles,
    /// After this time the roles are too old to trust. None: they never change.
    until: Option<Instant>,
}

/// The roles that all routes of a server share.
pub struct AccessTable(RwLock<State>);

impl Default for AccessTable {
    /// Refuses every caller until the first `replace`.
    fn default() -> Self {
        Self(RwLock::new(State {
            roles: Roles::default(),
            until: Some(Instant::now()),
        }))
    }
}

impl AccessTable {
    /// Uses these roles from now on, for at most `fresh`.
    pub fn replace(&self, roles: Roles, fresh: Option<Duration>) {
        let next = State {
            roles,
            until: deadline(fresh),
        };
        let old = {
            let mut state = self.0.write().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *state, next)
        };
        // A large table is freed after requests can read the new one.
        drop(old);
    }

    /// The roles did not change: they count for another `fresh`.
    pub fn keep(&self, fresh: Duration) {
        let mut state = self.0.write().unwrap_or_else(PoisonError::into_inner);
        state.until = deadline(Some(fresh));
    }

    /// What this caller may do. Without fresh roles nobody gets an answer: a
    /// role that was taken away must not work on because the database is down.
    pub fn of(&self, tenant: &str, user: &str, claimed: &[String]) -> Result<Access, Error> {
        let state = self.0.read().unwrap_or_else(PoisonError::into_inner);
        if state.until.is_some_and(|until| Instant::now() >= until) {
            return Err(Error::RolesUnknown);
        }
        let mut access = Access {
            permissions: claimed.iter().map(|name| name.as_str().into()).collect(),
            claimed: claimed.len(),
        };
        let member = state
            .roles
            .members
            .get(tenant)
            .and_then(|users| users.get(user));
        let named = claimed
            .iter()
            .filter_map(|name| state.roles.named.get(name.as_str()));
        for name in named.chain(member).flat_map(|names| names.iter()) {
            if !access.permits(name) {
                access.permissions.push(name.clone());
            }
        }
        Ok(access)
    }
}

fn deadline(fresh: Option<Duration>) -> Option<Instant> {
    fresh.map(|fresh| Instant::now() + fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(names: &[&str]) -> Vec<String> {
        names.iter().map(|&name| name.into()).collect()
    }

    fn table(fresh: Option<Duration>) -> AccessTable {
        let mut roles = Roles::default();
        roles.name("staff", &text(&["orders:read", "orders:write"]));
        roles.member(
            "acme",
            "ann",
            names(&text(&["orders:read", "orders:refund"])),
        );
        let table = AccessTable::default();
        table.replace(roles, fresh);
        table
    }

    #[test]
    fn a_token_and_stored_roles_add_up() {
        let table = table(None);
        let access = table.of("acme", "ann", &text(&["staff", "own"])).unwrap();
        assert_eq!(access.claimed, 2);
        let found: Vec<&str> = access.permissions.iter().map(|name| &**name).collect();
        assert_eq!(
            found,
            [
                "staff",
                "own",
                "orders:read",
                "orders:write",
                "orders:refund"
            ]
        );
        assert!(access.permits("orders:refund") && !access.permits("orders"));
    }

    #[test]
    fn a_role_counts_only_for_its_tenant_and_user() {
        let table = table(None);
        for (tenant, user) in [("beta", "ann"), ("acme", "bob"), ("acme", ""), ("", "ann")] {
            assert_eq!(table.of(tenant, user, &[]).unwrap().permissions, []);
        }
    }

    #[test]
    fn roles_that_are_too_old_or_missing_refuse_everybody() {
        let refused = Err(Error::RolesUnknown);
        assert_eq!(
            AccessTable::default().of("acme", "ann", &text(&["own"])),
            refused
        );
        let table = table(Some(Duration::ZERO));
        assert_eq!(table.of("acme", "ann", &text(&["own"])), refused);
        table.keep(Duration::from_secs(60));
        assert!(table.of("acme", "ann", &[]).unwrap().permits("orders:read"));
        table.replace(Roles::default(), None);
        assert!(!table.of("acme", "ann", &[]).unwrap().permits("orders:read"));
    }
}
