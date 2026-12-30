//! Two-step login with codes of an authenticator app (TOTP).

use crate::crypto;
use crate::fault::{FAILED_LOGIN, Fault};
use crate::flows::gate::{Gate, address_mark};
use crate::flows::sign_in::proven;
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
}

fn sealer(state: &State) -> Result<&Sealer, Fault> {
    state.sealer.as_ref().ok_or(Fault::NotFound)
}

fn belongs(user: &str) -> String {
    format!("totp:{user}")
}

fn open(state: &State, user: &str, row: &Totp) -> Result<zeroize::Zeroizing<Vec<u8>>, Fault> {
    let opened = state.sealer.as_ref().and_then(|sealer| sealer.open(&row.sealed, &belongs(user)));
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
    let secret = open(state, user, &row)?;
    match totp::matching_step(&secret, code, state.now(), row.last_step) {
        // Of two logins with one code, one raises the step.
        Some(step) => Ok(state.store.use_totp_step(user, step).await?),
        None => Ok(false),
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

pub(crate) async fn start(
    state: &State,
    caller: &Caller,
    password: &Secret,
    address: Option<&str>,
) -> Result<NewSecret, Fault> {
    full_account(caller)?;
    let sealer = sealer(state)?;
    let account = proven(state, caller, password, address).await?;
    let secret = zeroize::Zeroizing::new(crypto::random::<{ totp::SECRET_BYTES }>()?);
    let sealed = sealer.seal(secret.as_slice(), &belongs(&account.id))?;
    if !state.store.start_totp(&account.id, account.epoch, &sealed).await? {
        return Err(Fault::Conflict("Two-step login is on already. Turn it off first."));
    }
    Ok(NewSecret {
        secret: Secret::new(totp::base32(secret.as_slice())),
        uri: Secret::new(totp::uri(secret.as_slice(), &state.config.name, &account.username)),
    })
}

/// Turns it on with a first code. Gives the recovery codes.
pub(crate) async fn confirm(
    state: &State,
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
    let secret = open(state, &account.id, &row)?;
    let step = totp::matching_step(&secret, code.trim(), state.now(), row.last_step).ok_or(WRONG)?;
    let codes = totp::recovery_codes()?;
    let ids: Vec<String> = codes.iter().map(|c| totp::recovery_id(&account.id, c.expose())).collect();
    if !state.store.enable_totp(&account.id, account.epoch, &row.sealed, step, &ids).await? {
        return Err(WRONG);
    }
    gate.right(&*state.store).await?;
    Ok(codes)
}

pub(crate) async fn stop(
    state: &State,
    caller: &Caller,
    password: &Secret,
    code: &str,
    address: Option<&str>,
) -> Result<(), Fault> {
    full_account(caller)?;
    sealer(state)?;
    let account = proven(state, caller, password, address).await?;
    if is_on(state, &account.id).await? {
        prove(state, &account, code, address, false).await?;
    }
    Ok(state.store.remove_totp(&account.id, account.epoch).await?)
}
