//! The callers of fixed tokens, for development and tests.

use std::collections::HashMap;

use pyo3::prelude::*;
use ring::digest::{SHA256, digest};
use v2_security::{Authenticator, Caller as Id, StaticTokens};

use crate::values::Caller;

pub(crate) struct FixedAuth {
    tokens: StaticTokens,
    callers: Vec<Caller>,
    /// The tenant number of each caller, as the tokens gave it.
    tenant_of: Vec<u32>,
    /// The account of each caller for quotas. Several tokens can stand for one
    /// person. None: the token counts on its own.
    accounts: Vec<Option<String>>,
}

impl FixedAuth {
    /// Also gives the number of tenants.
    pub fn new(tokens: &[(String, Caller)]) -> (Self, usize) {
        let mut tenants = HashMap::new();
        let mut known = Vec::new();
        let mut tenant_of = Vec::with_capacity(tokens.len());
        for ((token, caller), id) in tokens.iter().zip(0u32..) {
            let next = tenants.len() as u32;
            let tenant = *tenants.entry(&caller.tenant).or_insert(next);
            known.push((&**token, Id { id, tenant }));
            tenant_of.push(tenant);
        }
        let auth = Self {
            tokens: StaticTokens::new(&known),
            callers: tokens.iter().map(|(_, caller)| caller.clone()).collect(),
            tenant_of,
            accounts: tokens.iter().map(|(_, caller)| account(caller)).collect(),
        };
        (auth, tenants.len())
    }

    /// The verified caller with this number, as the tenant checks name it.
    pub fn caller(&self, id: u32) -> Option<Id> {
        let tenant = *self.tenant_of.get(id as usize)?;
        Some(Id { id, tenant })
    }

    /// The callers as Python objects, by number.
    pub fn objects(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let object = |caller: &Caller| Ok(Bound::new(py, caller.clone())?.into_any().unbind());
        self.callers.iter().map(object).collect()
    }
}

/// A digest, because a user name can be long and is personal.
fn account(caller: &Caller) -> Option<String> {
    use std::fmt::Write;

    let hash = |id: &str| {
        let mut text = String::with_capacity(64);
        for byte in digest(&SHA256, id.as_bytes()).as_ref() {
            let _ = write!(text, "{byte:02x}");
        }
        text
    };
    (!caller.user_id.is_empty()).then(|| hash(&caller.user_id))
}

impl Authenticator for FixedAuth {
    fn verify(&self, token: &[u8]) -> Option<Id> {
        self.tokens.verify(token)
    }

    fn permits(&self, caller: Id, permission: &str) -> bool {
        let caller = self.callers.get(caller.id as usize);
        caller.is_some_and(|caller| caller.permissions.iter().any(|name| name == permission))
    }

    fn member(&self, caller: Id) -> Option<(&str, &str, &[String])> {
        let caller = self.callers.get(caller.id as usize)?;
        Some((&caller.tenant, &caller.user_id, &caller.permissions))
    }

    fn rate_subject(&self, caller: Id) -> Option<(&str, &str)> {
        let at = caller.id as usize;
        Some((
            &self.callers.get(at)?.tenant,
            self.accounts.get(at)?.as_deref()?,
        ))
    }
}
