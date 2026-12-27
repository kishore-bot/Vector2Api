//! `identity.verify/1`: `[token BYTES]` to `[tenant, user, permissions, NULL,
//! until]`. Answers at once and from memory: it runs on the network thread.

use v2_identity::{Refusal, unix_now};
use v2_sdk::{Args, Error, Reply, Val};

use crate::login::{SESSION_PREFIX, Session};
use crate::state::State;

pub(crate) fn refused(refusal: Refusal) -> Error {
    match refusal {
        Refusal::Unauthenticated => Error::refused("E_UNAUTHENTICATED", "the token is not valid"),
        Refusal::Unavailable => Error::refused("E_UNAVAILABLE", "the token cannot be checked now, try again later"),
    }
}

fn answer(tenant: String, user: String, permissions: Vec<String>, until: u64, at: Option<u64>) -> Reply {
    Reply::Value(Val::list([
        Val::from(tenant),
        Val::from(user),
        Val::list(permissions.into_iter().map(Val::from)),
        Val::Null,
        Val::from(i64::try_from(until).unwrap_or(i64::MAX)),
        // The time of the login, when the provider says it.
        at.and_then(|at| i64::try_from(at).ok()).map_or(Val::Null, Val::Int),
    ]))
}

impl State {
    /// A token of a provider, or the session cookie of a login of this module.
    pub(crate) fn verify(&self, token: &[u8], now: u64) -> Result<Reply, Error> {
        if let Some(sealed) = token.strip_prefix(SESSION_PREFIX) {
            let found: Option<Session> = self.login.as_ref().and_then(|login| login.session(sealed, now));
            let session = found.ok_or_else(|| refused(Refusal::Unauthenticated))?;
            return Ok(answer(session.tenant, session.user, session.permissions, session.until, None));
        }
        let verified = self.api.verify(token, now).map_err(refused)?;
        let identity = verified.identity;
        Ok(answer(identity.tenant, identity.user, identity.permissions, verified.until, identity.authenticated))
    }
}

pub(crate) fn service(state: &State, args: Args<'_>) -> Result<Reply, Error> {
    state.verify(args.bytes(0)?, unix_now())
}
