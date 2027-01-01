//! `identity.verify/1`: `[token BYTES]` to `[tenant, user, permissions, cap or NULL,
//! until, auth_time, binding]`. Answers at once and from memory: it runs on the
//! network thread.

use v2_identity::{Refusal, unix_now};
use v2_sdk::{Args, Error, Reply, Val};

use crate::login::{SESSION_PREFIX, Session};
use crate::settings::Dpop;
use crate::state::State;

pub(crate) fn refused(refusal: Refusal) -> Error {
    match refusal {
        Refusal::Unauthenticated => Error::refused("E_UNAUTHENTICATED", "the token is not valid"),
        Refusal::RanOut => Error::refused("E_RAN_OUT", "the token has run out"),
        Refusal::Unavailable => Error::refused("E_UNAVAILABLE", "the token cannot be checked now, try again later"),
    }
}

fn names(all: Vec<String>) -> Val {
    Val::list(all.into_iter().map(Val::from))
}

#[allow(clippy::too_many_arguments)] // The items of the answer.
fn answer(
    tenant: String,
    user: String,
    permissions: Vec<String>,
    cap: Option<Vec<String>>,
    until: u64,
    at: Option<u64>,
    binding: Val,
) -> Reply {
    Reply::Value(Val::list([
        Val::from(tenant),
        Val::from(user),
        names(permissions),
        cap.map_or(Val::Null, names),
        Val::from(i64::try_from(until).unwrap_or(i64::MAX)),
        // The time of the login, when the provider says it.
        at.and_then(|at| i64::try_from(at).ok()).map_or(Val::Null, Val::Int),
        binding,
    ]))
}

/// What the engine asks for with a token of a provider.
pub(crate) fn binding(mode: Dpop, key: Option<String>) -> Result<Val, Error> {
    match (mode, key) {
        // Without the check of a proof a bound token would be a bearer token.
        (Dpop::Off, Some(_)) => Err(refused(Refusal::Unauthenticated)),
        (_, Some(key)) => Ok(Val::from(key)),
        (Dpop::Required, None) => Ok(Val::Bool(true)),
        (_, None) => Ok(Val::Null),
    }
}

impl State {
    /// A token of a provider, or the session cookie of a login of this module.
    pub(crate) fn verify(&self, token: &[u8], now: u64) -> Result<Reply, Error> {
        if let Some(sealed) = token.strip_prefix(SESSION_PREFIX) {
            let found: Option<Session> = self.login.as_ref().and_then(|login| login.session(sealed, now));
            let session = found.ok_or_else(|| refused(Refusal::Unauthenticated))?;
            // A website session is a cookie. Where bound tokens are asked for, it
            // counts only as one.
            let required = self.dpop.iter().any(|(_, mode)| *mode == Dpop::Required);
            let binding = if required { Val::Bool(true) } else { Val::Null };
            return Ok(answer(session.tenant, session.user, session.permissions, None, session.until, None, binding));
        }
        let verified = self.api.verify(token, now).map_err(refused)?;
        let identity = verified.identity;
        let issuer = verified.claims.get("iss").and_then(|iss| iss.as_str());
        let mode = self.dpop.iter().find(|(known, _)| Some(known.as_str()) == issuer);
        let binding = binding(mode.map_or(Dpop::Off, |(_, mode)| *mode), identity.key)?;
        let at = identity.authenticated;
        Ok(answer(identity.tenant, identity.user, identity.permissions, identity.cap, verified.until, at, binding))
    }
}

pub(crate) fn service(state: &State, args: Args<'_>) -> Result<Reply, Error> {
    state.verify(args.bytes(0)?, unix_now())
}
