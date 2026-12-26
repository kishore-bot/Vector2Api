//! The callers of fixed tokens.

use v2_core::{Authenticator, Caller, StaticTokens};

pub(super) struct FixedAuth {
    pub(super) tokens: StaticTokens,
    /// Tenant and user of each caller.
    pub(super) people: Vec<(String, String)>,
    pub(super) permissions: Vec<Vec<String>>,
    pub(super) rate_subjects: Vec<Option<(String, String)>>,
}

impl Authenticator for FixedAuth {
    fn verify(&self, token: &[u8]) -> Option<Caller> {
        self.tokens.verify(token)
    }

    fn permits(&self, caller: Caller, permission: &str) -> bool {
        self.permissions
            .get(caller.id as usize)
            .is_some_and(|names| names.iter().any(|name| name == permission))
    }

    fn member(&self, caller: Caller) -> Option<(&str, &str, &[String])> {
        let at = caller.id as usize;
        let (tenant, user) = self.people.get(at)?;
        Some((tenant, user, self.permissions.get(at)?))
    }

    fn rate_subject(&self, caller: Caller) -> Option<(&str, &str)> {
        self.rate_subjects
            .get(caller.id as usize)?
            .as_ref()
            .map(|(tenant, account)| (tenant.as_str(), account.as_str()))
    }
}
