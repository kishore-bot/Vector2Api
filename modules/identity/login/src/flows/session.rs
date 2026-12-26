//! Sessions: start, the next refresh token, and the ends.

use crate::crypto;
use crate::fault::Fault;
use crate::flows::ended::{ended, keep_until};
use crate::flows::{Caller, full_account, own};
use crate::rules::refresh;
use crate::secret::Secret;
use crate::state::State;
use crate::store::{Account, Session};

const REFUSED: Fault = Fault::Forbidden("This refresh token is wrong, expired or used. Log in again.");

#[derive(Debug)]
pub(crate) struct Tokens {
    pub(crate) access: Secret,
    pub(crate) refresh: Secret,
    /// Seconds until the access token stops working.
    pub(crate) expires_in: i64,
    /// After a password change: how many API keys the account still has.
    pub(crate) api_keys: Option<usize>,
}

fn tokens(state: &State, account: &Account, refresh: Secret, now: i64) -> Result<Tokens, Fault> {
    let seconds = state.config.access;
    let access =
        state.signer.sign(&account.id, &account.tenant, &account.permissions, account.epoch, now, seconds)?;
    Ok(Tokens { access, refresh, expires_in: seconds, api_keys: None })
}

/// A new session. It is bound to the epoch that was read with the account, so a
/// password change at the same moment ends it.
pub(crate) async fn start(state: &State, account: &Account) -> Result<Tokens, Fault> {
    let now = state.now();
    state.store.prune_sessions(&account.id, now).await?;
    let id = crypto::random_id::<16>()?;
    let (token, digest) = refresh::issue(&id)?;
    let expires = now + state.config.refresh;
    let session = Session { id, user: account.id.clone(), digest, epoch: account.epoch, expires };
    state.store.add_session(&session).await?;
    tokens(state, account, token, now)
}

/// The next pair for a refresh token, which is then used up. A token that does not
/// fit its live session was used before or made up: the session ends.
pub(crate) async fn refresh(state: &State, token: &str) -> Result<Tokens, Fault> {
    let (id, old) = refresh::read(token).ok_or(REFUSED)?;
    let now = state.now();
    let (next, new) = refresh::issue(id)?;
    let Some((user, epoch)) = state.store.rotate_session(id, &old, &new, now).await? else {
        state.store.end_session(id).await?;
        return Err(REFUSED);
    };
    let account = state.store.account(&user).await?;
    match account.filter(|a| a.active() && a.epoch == epoch) {
        Some(account) => tokens(state, &account, next, now),
        None => {
            state.store.end_session(id).await?;
            Err(REFUSED)
        }
    }
}

/// Ends the session of this token. Its access token works until it expires.
pub(crate) async fn log_out(state: &State, token: &str) -> Result<(), Fault> {
    if let Some((id, _)) = refresh::read(token) {
        state.store.end_session(id).await?;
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
