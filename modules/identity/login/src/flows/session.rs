//! Sessions: start, the next refresh token, and the ends.
//!
//! A session is a row with an id that only its refresh token holds, so ending it
//! counts at once. It ends by itself after `idle` without a refresh, and at the
//! latest `refresh` after the login, whatever happens.

use crate::crypto;
use crate::fault::Fault;
use crate::flows::ended::{ended, keep_until};
use crate::flows::{Caller, full_account, own};
use crate::rules::access::Subject;
use crate::rules::refresh;
use crate::secret::Secret;
use crate::settings::Dpop;
use crate::state::State;
use crate::store::{Account, Session};

const UNPROVEN: Fault = Fault::Proof("This refresh token is bound to a key: send a DPoP proof of that key.");
const UNBOUND: Fault = Fault::Proof("This refresh token is not bound to a key: log in again with a DPoP proof.");
const REFUSED: Fault = Fault::Forbidden("This refresh token is wrong, expired or used. Log in again.");

#[derive(Debug)]
pub(crate) struct Tokens {
    pub(crate) access: Secret,
    pub(crate) refresh: Secret,
    /// Seconds until the access token stops working.
    pub(crate) expires_in: i64,
    /// Seconds until the refresh token stops working when it is not used.
    pub(crate) refresh_expires_in: i64,
    /// After a password change: how many API keys the account still has.
    pub(crate) api_keys: Option<usize>,
    /// Both tokens are bound to a key of the client.
    pub(crate) bound: bool,
}

/// What the session row holds: the hash of the newest refresh token, and for a
/// bound session its key. It stands here and not in the token, where a thief could
/// take it out. A hash is hex, so a point never stands in one.
fn with_key(digest: String, key: Option<&str>) -> String {
    match key {
        Some(key) => format!("{digest}.{key}"),
        None => digest,
    }
}

fn key_of(stored: &str) -> Option<&str> {
    stored.split_once('.').map(|(_, key)| key)
}

/// `left` is what the session still lives; no token outlives it.
#[allow(clippy::too_many_arguments)] // The parts of one session, each a value of its own.
fn tokens(
    state: &State,
    account: &Account,
    id: &str,
    refresh: Secret,
    now: i64,
    left: i64,
    authenticated: i64,
    key: Option<&str>,
) -> Result<Tokens, Fault> {
    let seconds = state.config.access.min(left);
    let sid = refresh::public_id(id);
    let who = Subject {
        user: &account.id,
        tenant: &account.tenant,
        permissions: &account.permissions,
        epoch: account.epoch,
        sid: &sid,
        authenticated: (authenticated > 0).then_some(authenticated),
        key,
    };
    let access = state.signer.sign(&who, now, seconds)?;
    let bound = key.is_some();
    Ok(Tokens { access, refresh, expires_in: seconds, refresh_expires_in: left, api_keys: None, bound })
}

/// A new session after a full login. It is bound to the epoch that was read with
/// the account, so a password change at the same moment ends it.
pub(crate) async fn start(state: &State, account: &Account, key: Option<&str>) -> Result<Tokens, Fault> {
    open(state, account, state.now(), key).await
}

/// A new session that does not count as a recent login: not every proof that the
/// account asks for was given.
pub(crate) async fn start_unproven(state: &State, account: &Account, key: Option<&str>) -> Result<Tokens, Fault> {
    open(state, account, 0, key).await
}

async fn open(state: &State, account: &Account, authenticated: i64, key: Option<&str>) -> Result<Tokens, Fault> {
    let now = state.now();
    state.store.prune_sessions(&account.id, now).await?;
    let id = crypto::random_id::<16>()?;
    let (token, digest) = refresh::issue(&id)?;
    let digest = with_key(digest, key);
    let (expires, ends) = (now + state.config.idle(), now + state.config.refresh);
    let user = account.id.clone();
    let session = Session { id: id.clone(), user, digest, epoch: account.epoch, expires, ends, authenticated };
    state.store.add_session(&session).await?;
    tokens(state, account, &id, token, now, expires.min(ends) - now, authenticated, key)
}

/// The next pair for a refresh token, which is then used up. A token that does not
/// fit its live session was used before or made up: the session ends.
///
/// `proven`: the key of the DPoP proof of the request. A session with a key is
/// refreshed only with a proof of it; without it nothing is used up and no session
/// ends, so that a thief cannot log the owner out. A session without a key is bound
/// from now on, but not with `required`: there it is the cookie session of a
/// browser, which gives no token for a header.
pub(crate) async fn refresh(state: &State, token: &str, proven: Option<&str>) -> Result<Tokens, Fault> {
    let (id, old) = refresh::read(token).ok_or(REFUSED)?;
    let stored = state.store.session_digest(id).await?.ok_or(REFUSED)?;
    let bound = key_of(&stored);
    if bound.is_some() && bound != proven {
        return Err(UNPROVEN);
    }
    if bound.is_none() && proven.is_some() && state.config.dpop == Dpop::Required {
        return Err(UNBOUND);
    }
    let now = state.now();
    let (next, new) = refresh::issue(id)?;
    let (old, new) = (with_key(old, bound), with_key(new, proven));
    let idle = now + state.config.idle();
    let Some(found) = state.store.rotate_session(id, &old, &new, now, idle).await? else {
        end(state, id).await?;
        return Err(REFUSED);
    };
    let account = state.store.account(&found.user).await?;
    match account.filter(|a| a.active() && a.epoch == found.epoch) {
        Some(account) => {
            tokens(state, &account, id, next, now, idle.min(found.ends) - now, found.authenticated, proven)
        }
        None => {
            end(state, id).await?;
            Err(REFUSED)
        }
    }
}

/// Ends one session and its access token. This worker knows at once, the others
/// after their next read of the ended sessions.
async fn end(state: &State, id: &str) -> Result<(), Fault> {
    let (sid, until) = (refresh::public_id(id), keep_until(state));
    if state.store.end_session(id, &sid, until).await? {
        state.ended.add_session(&sid, until);
    }
    Ok(())
}

/// Ends the session of this token, and with it its access token. A bound token
/// needs the proof of its key, like every use of it.
pub(crate) async fn log_out(state: &State, token: &str, proven: Option<&str>) -> Result<(), Fault> {
    if let Some((id, _)) = refresh::read(token) {
        let stored = state.store.session_digest(id).await?;
        let bound = stored.as_deref().and_then(key_of);
        if bound.is_some() && bound != proven {
            return Err(UNPROVEN);
        }
        end(state, id).await?;
    }
    Ok(())
}

/// Ends every session of the caller. API keys stay.
pub(crate) async fn log_out_all(state: &State, caller: &Caller) -> Result<(), Fault> {
    full_account(caller)?;
    let account = own(state, caller).await?;
    if !state.store.bump_epoch(&account.id, account.epoch, keep_until(state)).await? {
        return Err(Fault::Conflict("The account changed at the same moment. Try again."));
    }
    ended(state, &account.id, account.epoch + 1);
    Ok(())
}
