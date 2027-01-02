//! `identity.verify/1`: `[token BYTES]` -> `[tenant, user, permissions, cap, until]`,
//! and for an access token the time of its login.
//! It answers at once, from memory: no database, no file, no slow lock.

use std::sync::Arc;
use std::time::Instant;

use v2_sdk::{Args, Error, Reply, Val};

use crate::rules::api_key;
use crate::settings::Dpop;
use crate::state::State;

/// The most seconds that the engine may keep the answer for an access token.
/// After that it asks again, and an ended account is refused.
const KEPT: i64 = 5;

fn refused() -> Error {
    Error::refused("E_UNAUTHENTICATED", "the token is not accepted")
}

fn texts(items: &[String]) -> Val {
    Val::list(items.iter().map(|item| Val::from(item.as_str())))
}

pub(crate) fn verify(state: &Arc<State>, args: Args<'_>) -> Result<Reply, Error> {
    let token = std::str::from_utf8(args.bytes(0)?).map_err(|_| refused())?;
    judge(state, token, Instant::now())
}

pub(crate) fn judge(state: &State, token: &str, at: Instant) -> Result<Reply, Error> {
    let now = state.now();
    let answer = if token.starts_with(api_key::PREFIX) {
        if !state.config.api_keys {
            return Err(refused());
        }
        let digest = api_key::lookup(token).ok_or_else(refused)?;
        let (entry, _) = state
            .keys
            .find(&digest, at)
            .map_err(|_| Error::refused("E_UNAVAILABLE", "API keys cannot be checked now. Try again."))?
            .ok_or_else(refused)?;
        if entry.expires != 0 && entry.expires <= now {
            return Err(refused());
        }
        Val::list([
            Val::from(entry.tenant.as_str()),
            Val::from(entry.user.as_str()),
            texts(&entry.permissions),
            texts(&entry.cap),
            // Now: the engine does not keep the answer, so a removed key stops as
            // soon as the table says so. The lookup costs one hash.
            Val::Int(now),
        ])
    } else {
        let claims = state.signer.read(token, now).ok_or_else(refused)?;
        if state.ended.refuses(&claims.sub, claims.epoch) || state.ended.refuses_session(&claims.sid) {
            return Err(refused());
        }
        // After the ends: an answer that is still being sent is cut by a logout, and not
        // by the time of its token.
        if claims.exp <= now {
            return Err(Error::refused("E_RAN_OUT", "the token has run out"));
        }
        // What the engine asks for with this token: see `engine/python` verify.
        let binding = match (claims.cnf, state.config.dpop) {
            // Bound while DPoP was on: it is never taken without a proof.
            (Some(_), Dpop::Off) => return Err(refused()),
            (Some(cnf), _) => Val::Text(cnf.jkt),
            (None, Dpop::Required) => Val::Bool(true),
            (None, _) => Val::Null,
        };
        // For another program: the roles of the person count too, and then the cap.
        let held = claims.held.as_ref().unwrap_or(&claims.permissions);
        let cap = claims.cap.as_deref().map_or(Val::Null, texts);
        Val::list([
            Val::Text(claims.tenant),
            Val::Text(claims.sub),
            texts(held),
            cap,
            Val::Int(claims.exp.min(now + KEPT)),
            claims.auth_time.map_or(Val::Null, Val::Int),
            binding,
        ])
    };
    Ok(Reply::Value(answer))
}
