//! API keys of a user, managed by the user after a login, never by a key.

use std::sync::Arc;

use v2_sdk::Level;

use crate::crypto;
use crate::fault::Fault;
use crate::flows::notices::{self, Change};
use crate::flows::sign_in::proven;
use crate::flows::{Caller, full_account, own, two_step};
use crate::rules::{api_key, duration};
use crate::secret::Secret;
use crate::state::State;
use crate::store::ApiKey;

const MOST_SECONDS: i64 = 3660 * 86400;

#[derive(Debug)]
pub(crate) struct NewKey<'a> {
    pub(crate) name: &'a str,
    pub(crate) permissions: &'a [String],
    /// Such as "90d". "": it works until it is removed.
    pub(crate) expires_in: &'a str,
}

/// Reads the table again now, so this worker sees a change at once.
pub(crate) async fn renew(state: &State) {
    if !state.config.api_keys {
        return;
    }
    match state.keys.renew(&*state.store).await {
        Ok(false) => {}
        Ok(true) => (state.log)(Level::Error, "login: there are too many API keys; some do not work"),
        Err(error) => (state.log)(Level::Error, &format!("login: the API keys cannot be read: {error:?}")),
    }
}

fn on(state: &State) -> Result<(), Fault> {
    if state.config.api_keys { Ok(()) } else { Err(Fault::NotFound) }
}

/// The key is shown only now; its hash is stored.
pub(crate) async fn create(
    state: &Arc<State>,
    caller: &Caller,
    password: &Secret,
    code: &str,
    new: NewKey<'_>,
    address: Option<&str>,
) -> Result<(Secret, ApiKey), Fault> {
    on(state)?;
    full_account(caller)?;
    let name = new.name.trim();
    if !(1..=64).contains(&name.chars().count()) {
        return Err(Fault::invalid("name: 1 to 64 characters"));
    }
    let expires = match new.expires_in {
        "" => 0,
        text => {
            let seconds = duration::parse(text).filter(|s| (60..=MOST_SECONDS).contains(s));
            state.now() + seconds.ok_or_else(|| Fault::invalid("expires_in: a time such as \"90d\", or empty"))?
        }
    };
    let account = proven(state, caller, password, address).await?;
    let cap = api_key::cap(new.permissions, &account.permissions, &caller.permissions)?;
    // Last: a request that is refused for another reason uses no code up.
    two_step::demand(state, &account, code, address).await?;
    let (key, digest) = api_key::issue()?;
    let row = ApiKey {
        id: crypto::random_id::<16>()?,
        user: account.id.clone(),
        digest,
        tenant: account.tenant.clone(),
        name: name.to_owned(),
        cap,
        expires,
    };
    // The store checks the epoch of the proof again: a password reset since then
    // means that this key is never stored.
    if !state.store.add_key(&row, account.epoch, api_key::MOST_PER_USER).await? {
        return Err(Fault::Conflict("A user has at most 20 keys. Remove one first."));
    }
    notices::changed(state, &account, Change::KeyMade);
    renew(state).await;
    Ok((key, row))
}

pub(crate) async fn list(state: &State, caller: &Caller) -> Result<Vec<ApiKey>, Fault> {
    on(state)?;
    full_account(caller)?;
    let account = own(state, caller).await?;
    Ok(state.store.keys_of(&account.id).await?)
}

pub(crate) async fn remove(state: &State, caller: &Caller, id: &str) -> Result<(), Fault> {
    on(state)?;
    full_account(caller)?;
    let account = own(state, caller).await?;
    if id.len() > 32 || !state.store.remove_key(&account.id, id).await? {
        return Err(Fault::NotFound);
    }
    renew(state).await;
    Ok(())
}

/// Every key of the caller. Gives how many there were.
pub(crate) async fn remove_all(state: &State, caller: &Caller) -> Result<i64, Fault> {
    on(state)?;
    full_account(caller)?;
    let account = own(state, caller).await?;
    let removed = state.store.remove_keys(&account.id).await?;
    renew(state).await;
    Ok(removed)
}
