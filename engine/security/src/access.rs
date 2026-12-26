//! What the roles of a caller allow. The application fills the table and
//! replaces it when roles change. It is read before a request reaches a handler.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use v2_core::Error;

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
    pub fn of_names(claimed: &[String]) -> Self {
        Self {
            permissions: claimed.iter().map(|name| name.as_str().into()).collect(),
            claimed: claimed.len(),
        }
    }

    /// Keeps only the names that are in `cap` too.
    pub fn capped(mut self, cap: &[String]) -> Self {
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
    /// Roles are stored: a role name kept with a job counts only while its member has it.
    stored: bool,
    /// Tenant, then user, to the names of the roles that are stored for them.
    held: HashMap<Box<str>, HashMap<Box<str>, Names>>,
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

    /// These roles are stored ones, so who holds a role is known.
    pub fn stored(&mut self) {
        self.stored = true;
    }

    /// The role names that are stored for this user.
    pub fn holds(&mut self, tenant: &str, user: &str, roles: Names) {
        let users = self.held.entry(tenant.into()).or_default();
        users.insert(user.into(), roles);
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

    /// What of `stored` (a list of names kept with a job) this caller still has:
    /// permissions of the stored roles of today, and what a role name in the list
    /// gives today, with the role names themselves. Never more than `stored`, and
    /// never a name only because it was stored, so a role that was taken away is
    /// gone. Without fresh roles nobody gets an answer.
    pub fn still(&self, tenant: &str, user: &str, stored: &[String]) -> Result<Vec<String>, Error> {
        let state = self.0.read().unwrap_or_else(PoisonError::into_inner);
        if state.until.is_some_and(|until| Instant::now() >= until) {
            return Err(Error::RolesUnknown);
        }
        let member = state.roles.members.get(tenant).and_then(|users| users.get(user));
        let held = state.roles.held.get(tenant).and_then(|users| users.get(user));
        // With stored roles a role that was taken away must not live on by its name.
        let has = |role: &str| {
            state.roles.named.contains_key(role)
                && (!state.roles.stored || held.is_some_and(|held| held.iter().any(|one| **one == *role)))
        };
        let named = stored.iter().filter(|name| has(name));
        let named = named.filter_map(|name| state.roles.named.get(name.as_str()));
        let given: Vec<&Names> = named.chain(member).collect();
        let kept = stored.iter().filter(|wanted| {
            has(wanted)
                || given.iter().any(|names| names.iter().any(|name| **name == **wanted))
        });
        Ok(kept.cloned().collect())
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
    fn a_stored_list_keeps_only_what_the_roles_give_today() {
        let table = table(None);
        let stored = text(&["staff", "orders:write", "orders:refund", "orders:delete"]);
        // Ann: her own role gives the refund. `orders:delete` is nowhere: gone.
        assert_eq!(
            table.still("acme", "ann", &stored).unwrap(),
            text(&["staff", "orders:write", "orders:refund"])
        );
        // The same list for another tenant has only what the role name gives.
        assert_eq!(table.still("beta", "ann", &stored).unwrap(), text(&["staff", "orders:write"]));
        // A role that was taken away: its permissions do not live on in the list.
        table.replace(Roles::default(), None);
        assert_eq!(table.still("acme", "ann", &stored), Ok(Vec::new()));
        assert_eq!(
            AccessTable::default().still("acme", "ann", &stored),
            Err(Error::RolesUnknown)
        );
    }

    #[test]
    fn with_stored_roles_a_role_that_was_taken_away_ends_for_jobs_too() {
        let held = |holds: bool| {
            let mut roles = Roles::default();
            roles.stored();
            roles.name("staff", &text(&["orders:read"]));
            if holds {
                roles.holds("acme", "ann", names(&text(&["staff"])));
                roles.member("acme", "ann", names(&text(&["orders:read"])));
            }
            let table = AccessTable::default();
            table.replace(roles, None);
            table.still("acme", "ann", &text(&["staff", "orders:read"])).unwrap()
        };
        assert_eq!(held(true), text(&["staff", "orders:read"]));
        assert_eq!(held(false), Vec::<String>::new());
    }

    #[test]
    fn a_cap_counts_after_the_roles() {
        let table = table(None);
        let access = table.of("acme", "ann", &text(&["staff"])).unwrap();
        let capped = access.capped(&text(&["orders:read", "orders:delete"]));
        assert!(capped.permits("orders:read"));
        for name in ["staff", "orders:write", "orders:refund", "orders:delete"] {
            assert!(!capped.permits(name), "{name}");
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
