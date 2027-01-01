//! The door of the app: who turns a token into a caller. It is either the fixed
//! tokens of dev and tests, or the modules that say so in `[auth]`.

use std::collections::HashMap;
use std::sync::Arc;

use pyo3::prelude::*;
use v2_security::{
    AccessTable, CookieLogin, Identity, IdentityAuthenticator, Origins, Refusal, TokenKey, token_key,
};

use crate::values::Caller;

/// How the closed routes of the app and of its modules check a request.
pub(super) struct Door {
    pub auth: Arc<dyn IdentityAuthenticator>,
    /// `[auth] cookie` of an auth module.
    pub cookie: Option<Arc<CookieLogin>>,
    /// The roles of the app. They count on every closed route.
    pub roles: Option<Arc<AccessTable>>,
    /// The websites that may open a session: this server and `[cors] origins`.
    pub origins: Arc<Origins>,
}

impl Door {
    /// The route takes a token that the door knows.
    pub fn guard(&self, route: v2_runtime::Route) -> v2_runtime::Route {
        let mut route = route.identity_bearer(self.auth.clone());
        if let Some(roles) = &self.roles {
            route = route.roles(roles.clone());
        }
        match &self.cookie {
            Some(cookie) => route.cookie(cookie.clone()),
            None => route,
        }
    }
}

/// The callers of fixed tokens. The lookup is by a digest of the token, so its
/// timing says nothing about a token.
pub(super) struct FixedTokens(HashMap<TokenKey, Arc<Identity>>);

impl FixedTokens {
    pub fn new(py: Python<'_>, tokens: &[(String, Caller)]) -> PyResult<Self> {
        let mut known = HashMap::with_capacity(tokens.len());
        for (token, caller) in tokens {
            let key = token_key(token.as_bytes());
            let mut identity = Identity::new(
                caller.tenant.clone(),
                caller.user_id.clone(),
                caller.permissions.clone(),
                None,
            )
            .of_fixed();
            // Without a user name each token counts on its own.
            if caller.user_id.is_empty() {
                identity = identity.with_account(key);
            }
            identity.keep(Bound::new(py, caller.clone())?.into_any().unbind());
            known.insert(key, Arc::new(identity));
        }
        Ok(Self(known))
    }
}

impl IdentityAuthenticator for FixedTokens {
    fn verify(&self, token: &[u8]) -> Result<Arc<Identity>, Refusal> {
        if self.0.is_empty() {
            return Err(Refusal::Unknown);
        }
        self.0.get(&token_key(token)).cloned().ok_or(Refusal::Unknown)
    }
}
