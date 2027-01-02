//! Two-step login with codes of an authenticator app (TOTP).

use std::sync::Arc;

use v2_sdk::Level;

use crate::crypto;
use crate::fault::{FAILED_LOGIN, Fault};
use crate::flows::gate::{Gate, address_mark};
use crate::flows::notices::{self, Change};
use crate::flows::sign_in::{CODE_NEEDED, proven};
use crate::flows::{Caller, full_account, own};
use crate::rules::seal::Sealer;
use crate::rules::totp;
use crate::secret::Secret;
use crate::state::State;
use crate::store::{Account, Totp};

const WRONG: Fault = Fault::Forbidden("The code is wrong.");

#[derive(Debug)]
pub(crate) struct NewSecret {
    /// Shown once: typed into the app, or read as a QR code from `uri`.
    pub(crate) secret: Secret,
    pub(crate) uri: Secret,
    /// What logs in without a code, now and later: a person who switches this on
    /// after a theft looks at them.
    pub(crate) api_keys: usize,
    pub(crate) passkeys: usize,
}

fn sealer(state: &State) -> Result<&Sealer, Fault> {
    state.sealer.as_ref().ok_or(Fault::NotFound)
}

fn belongs(user: &str) -> String {
    format!("totp:{user}")
}

/// The secret, and whether `previous_data` sealed it.
fn open(state: &State, user: &str, row: &Totp) -> Result<(zeroize::Zeroizing<Vec<u8>>, bool), Fault> {
    let opened = state.sealer.as_ref().and_then(|sealer| sealer.open_any(&row.sealed, &belongs(user)));
    opened.ok_or_else(|| Fault::internal("a two-step secret cannot be opened: is totp on, with its keys?"))
}

/// Also when `totp` was switched off later: an account that turned it on keeps it,
/// and the login then fails instead of passing without the code.
pub(crate) async fn is_on(state: &State, user: &str) -> Result<bool, Fault> {
    Ok(state.store.totp(user).await?.is_some_and(|row| row.enabled))
}

/// Whether this code, or recovery code, is good. It is used up.
pub(crate) async fn check_code(state: &State, user: &str, code: &str) -> Result<bool, Fault> {
    let Some(row) = state.store.totp(user).await?.filter(|row| row.enabled) else {
        return Ok(false);
    };
    let code = code.trim();
    if code.len() > 32 {
        return Ok(false);
    }
    if code.len() != totp::DIGITS {
        return Ok(state.store.use_recovery(user, &totp::recovery_id(user, code)).await?);
    }
    let (secret, old) = open(state, user, &row)?;
    let good = match totp::matching_step(&secret, code, state.now(), row.last_step) {
        // Of two logins with one code, one raises the step.
        Some(step) => state.store.use_totp_step(user, step).await?,
        None => false,
    };
    if good && old {
        renew_seal(state, user, &row, &secret).await;
    }
    Ok(good)
}

/// Seals a secret with the key of today, so that `previous_data` can go one day. The
/// login goes on when this fails: the next one tries again.
async fn renew_seal(state: &State, user: &str, row: &Totp, secret: &[u8]) {
    let Ok(sealed) = sealer(state).and_then(|sealer| sealer.seal(secret, &belongs(user))) else { return };
    if state.store.reseal_totp(user, &row.sealed, &sealed).await.is_err() {
        (state.log)(Level::Warn, "login: a two-step secret was not sealed with the new login.data");
    }
}

/// Uses the code up, behind the lock of the codes. A wrong or used code and a
/// locked account give the same answer.
pub(crate) async fn prove(
    state: &State,
    account: &Account,
    code: &str,
    address: Option<&str>,
    known: bool,
) -> Result<(), Fault> {
    let mut gate = Gate::codes(&account.username, address, known);
    if !gate.enter(&*state.store, state.now()).await? || !check_code(state, &account.id, code).await? {
        return Err(Fault::Forbidden(FAILED_LOGIN));
    }
    gate.right(&*state.store).await
}

/// While two-step login is on, what gives a new way into the account asks a code
/// too: a stolen access token and the password must not be enough. The password is
/// checked before, so a wrong one uses no code up. `false`: two-step is off.
pub(crate) async fn demand(state: &State, account: &Account, code: &str, address: Option<&str>) -> Result<bool, Fault> {
    if !is_on(state, &account.id).await? {
        return Ok(false);
    }
    if code.is_empty() {
        return Err(Fault::Forbidden(CODE_NEEDED));
    }
    let known = address.map(address_mark).is_some_and(|mark| account.known.contains(&mark));
    prove(state, account, code, address, known).await?;
    Ok(true)
}

pub(crate) async fn start(
    state: &State,
    caller: &Caller,
    password: &Secret,
    address: Option<&str>,
) -> Result<NewSecret, Fault> {
    full_account(caller)?;
    let sealer = sealer(state)?;
    let account = proven(state, caller, password, address).await?;
    // Only what is switched on in this app can log in.
    let api_keys = if state.config.api_keys { state.store.keys_of(&account.id).await?.len() } else { 0 };
    let passkeys = match state.config.passkeys.is_empty() {
        true => 0,
        false => state.store.passkeys_of(&account.id).await?.len(),
    };
    let secret = zeroize::Zeroizing::new(crypto::random::<{ totp::SECRET_BYTES }>()?);
    let sealed = sealer.seal(secret.as_slice(), &belongs(&account.id))?;
    if !state.store.start_totp(&account.id, account.epoch, &sealed).await? {
        return Err(Fault::Conflict("Two-step login is on already. Turn it off first."));
    }
    Ok(NewSecret {
        secret: Secret::new(totp::base32(secret.as_slice())),
        uri: Secret::new(totp::uri(secret.as_slice(), &state.config.name, &account.username)),
        api_keys,
        passkeys,
    })
}

/// Turns it on with a first code. Gives the recovery codes.
pub(crate) async fn confirm(
    state: &Arc<State>,
    caller: &Caller,
    code: &str,
    address: Option<&str>,
) -> Result<Vec<Secret>, Fault> {
    full_account(caller)?;
    sealer(state)?;
    let account = own(state, caller).await?;
    let known = address.map(address_mark).is_some_and(|mark| account.known.contains(&mark));
    let mut gate = Gate::codes(&account.username, address, known);
    if !gate.enter(&*state.store, state.now()).await? {
        return Err(Fault::Forbidden(FAILED_LOGIN));
    }
    // A secret of an older epoch (before a reset) never turns on.
    let row = state.store.totp(&account.id).await?.filter(|row| !row.enabled && row.epoch == account.epoch);
    let row = row.ok_or(WRONG)?;
    let (secret, _) = open(state, &account.id, &row)?;
    let step = totp::matching_step(&secret, code.trim(), state.now(), row.last_step).ok_or(WRONG)?;
    let codes = totp::recovery_codes()?;
    let ids: Vec<String> = codes.iter().map(|c| totp::recovery_id(&account.id, c.expose())).collect();
    if !state.store.enable_totp(&account.id, account.epoch, &row.sealed, step, &ids).await? {
        return Err(WRONG);
    }
    notices::changed(state, &account, Change::TwoStepOn);
    gate.right(&*state.store).await?;
    Ok(codes)
}

pub(crate) async fn stop(
    state: &Arc<State>,
    caller: &Caller,
    password: &Secret,
    code: &str,
    address: Option<&str>,
) -> Result<(), Fault> {
    full_account(caller)?;
    sealer(state)?;
    let account = proven(state, caller, password, address).await?;
    let on = is_on(state, &account.id).await?;
    if on {
        prove(state, &account, code, address, false).await?;
    }
    // Of two calls, one removes it and tells.
    if state.store.remove_totp(&account.id, account.epoch).await? && on {
        notices::changed(state, &account, Change::TwoStepOff);
    }
    Ok(())
}
