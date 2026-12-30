//! Log in with a password, and change it.

use std::sync::Arc;

use v2_sdk::Level;

use crate::fault::{FAILED_LOGIN, Fault};
use crate::flows::ended::{ended, keep_until};
use crate::flows::gate::{Gate, address_mark};
use crate::flows::notices::{self, Change};
use crate::flows::session::{self, Tokens};
use crate::flows::{Caller, full_account, own, two_step};
use crate::rules::{password, username};
use crate::secret::Secret;
use crate::state::State;
use crate::store::Account;

pub(crate) const CODE_NEEDED: &str = "Give the code of your authenticator app too, in `code`.";
const REFUSED: Fault = Fault::Forbidden(FAILED_LOGIN);
/// Addresses an account remembers.
const KNOWN: usize = 8;

/// Every failure is the same answer, whether the name is unknown, the password is
/// wrong, the account is off or locked, and each takes the work of a hash.
pub(crate) async fn log_in(
    state: &State,
    name: &str,
    password: &Secret,
    code: &str,
    address: Option<&str>,
    key: Option<&str>,
) -> Result<Tokens, Fault> {
    let stored_name = username::normalize(name);
    let key_name = stored_name.clone().unwrap_or_else(|| name.chars().take(64).collect());
    let account = match &stored_name {
        Some(name) => state.store.account_by_name(name).await?,
        None => None,
    };
    let mark = address.map(address_mark);
    let known = account.as_ref().zip(mark.as_ref()).is_some_and(|(a, mark)| a.known.contains(mark));
    let mut gate = Gate::new(&key_name, address, known);
    let open = gate.enter(&*state.store, state.now()).await?;
    let stored = account.as_ref().map(|a| a.password.as_str());
    let checked = match state.hashing.check(password, stored, state.cost()).await {
        Ok(checked) => checked,
        // Too busy to judge: it must not count against the owner.
        Err(fault) => {
            gate.undo(&*state.store).await?;
            return Err(fault);
        }
    };
    let Some(account) = account.filter(|a| open && checked.matches && a.active()) else {
        return Err(REFUSED);
    };
    if two_step::is_on(state, &account.id).await? {
        if code.is_empty() {
            // The password was right: this attempt does not count.
            gate.right(&*state.store).await?;
            return Err(Fault::Forbidden(CODE_NEEDED));
        }
        let mut codes = Gate::codes(&account.username, address, known);
        if !codes.enter(&*state.store, state.now()).await? || !two_step::check_code(state, &account.id, code).await? {
            return Err(REFUSED);
        }
        codes.right(&*state.store).await?;
    }
    gate.right(&*state.store).await?;
    if checked.rehash {
        // Too busy for the new hash: the login counts, and the next one renews it.
        if let Ok(next) = state.hashing.hash(password, state.cost()).await {
            state.store.rehash(&account.id, &account.password, &next).await?;
        }
    }
    if let Some(mark) = mark.filter(|_| !known) {
        remember(state, &account, mark).await?;
    }
    session::start(state, &account, key).await
}

async fn remember(state: &State, account: &Account, mark: String) -> Result<(), Fault> {
    let mut next = account.known.clone();
    next.push(mark);
    let over = next.len().saturating_sub(KNOWN);
    next.drain(..over);
    // Lost to another login at the same moment: the next login stores it.
    state.store.set_known(&account.id, &account.known, &next).await?;
    Ok(())
}

/// The account of a caller who gives the password again. Wrong ones count.
pub(crate) async fn proven(
    state: &State,
    caller: &Caller,
    password: &Secret,
    address: Option<&str>,
) -> Result<Account, Fault> {
    full_account(caller)?;
    let account = own(state, caller).await?;
    let known = address.map(address_mark).is_some_and(|mark| account.known.contains(&mark));
    let mut gate = Gate::new(&account.username, address, known);
    let open = gate.enter(&*state.store, state.now()).await?;
    let checked = match state.hashing.check(password, Some(&account.password), state.cost()).await {
        Ok(checked) => checked,
        Err(fault) => {
            gate.undo(&*state.store).await?;
            return Err(fault);
        }
    };
    if !open || !checked.matches {
        return Err(REFUSED);
    }
    gate.right(&*state.store).await?;
    Ok(account)
}

/// Ends every session, and starts a new one for this device. API keys and passkeys
/// stay: the answer says how many keys there are, so that a website can offer to
/// remove them. With two-step login a code is asked too.
pub(crate) async fn change_password(
    state: &Arc<State>,
    caller: &Caller,
    old: &Secret,
    new: &Secret,
    code: &str,
    address: Option<&str>,
    key: Option<&str>,
) -> Result<Tokens, Fault> {
    full_account(caller)?;
    password::check_policy(new.expose())?;
    let mut account = proven(state, caller, old, address).await?;
    two_step::demand(state, &account, code, address).await?;
    let next = state.hashing.hash(new, state.cost()).await?;
    if !state.store.set_password(&account.id, account.epoch, &next, keep_until(state)).await? {
        return Err(Fault::Conflict("The account changed at the same moment. Try again."));
    }
    account.epoch += 1;
    ended(state, &account.id, account.epoch);
    notices::changed(state, &account, Change::PasswordChanged);
    // Every proof that the account asks for was given: this counts as a login.
    let mut tokens = session::start(state, &account, key).await?;
    if state.config.api_keys {
        // The password is changed already: a count that fails is only left out.
        match state.store.keys_of(&account.id).await {
            Ok(keys) => tokens.api_keys = Some(keys.len()),
            Err(error) => (state.log)(Level::Warn, &format!("login: the API keys were not counted: {error:?}")),
        }
    }
    Ok(tokens)
}
