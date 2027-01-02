//! What the app's own code does with accounts: create, permissions, off, delete.
//! The tenant is the one of the request that runs, or given by the app outside a
//! request. Nothing here trusts a value of a client.

use std::sync::Arc;

use crate::fault::Fault;
use crate::flows::api_keys::renew;
use crate::flows::ended::{ended, keep_until};
use crate::flows::notices::{self, Change};
use crate::flows::sign_up::account;
use crate::flows::{Caller, full_account};
use crate::rules::{password, permission, tenant, username};
use crate::secret::Secret;
use crate::state::State;
use crate::store::{Account, Passkey};

/// The tenant to act in. A request acts in its own tenant only, and an API key
/// cannot manage accounts.
pub(crate) fn tenant_of(caller: Option<&Caller>, named: Option<&str>) -> Result<String, Fault> {
    let found = match caller {
        Some(caller) => {
            full_account(caller)?;
            if named.is_some_and(|named| named != caller.tenant) {
                return Err(Fault::Forbidden("A request manages accounts of its own tenant only."));
            }
            caller.tenant.as_str()
        }
        None => named.ok_or_else(|| Fault::invalid("tenant: name it when no request runs"))?,
    };
    if !tenant::valid(found) {
        return Err(Fault::invalid("tenant: 1 to 256 bytes"));
    }
    Ok(found.to_owned())
}

fn checked(permissions: &[String]) -> Result<Vec<String>, Fault> {
    let mut all = permissions.to_vec();
    all.sort();
    all.dedup();
    if all.len() > permission::MOST || !all.iter().all(|name| permission::valid(name)) {
        return Err(Fault::invalid("permissions: at most 64 names without spaces"));
    }
    Ok(all)
}

pub(crate) async fn create(
    state: &State,
    tenant: &str,
    name: &str,
    password: &Secret,
    permissions: &[String],
) -> Result<Account, Fault> {
    let name = username::normalize(name).ok_or_else(|| Fault::invalid(username::WRONG))?;
    password::check_policy(password.expose())?;
    let permissions = checked(permissions)?;
    let hash = state.hashing.hash(password, state.cost()).await?;
    let account = account(tenant, name, hash, permissions, true)?;
    if !state.store.add_account(&account).await? {
        return Err(Fault::Conflict("That username is taken."));
    }
    Ok(account)
}

pub(crate) async fn user(state: &State, tenant: &str, id: &str) -> Result<Account, Fault> {
    let account = state.store.account(id).await?;
    account.filter(|a| a.tenant == tenant).ok_or(Fault::NotFound)
}

/// Every API key of an account. Gives how many there were.
pub(crate) async fn remove_keys(state: &State, tenant: &str, id: &str) -> Result<i64, Fault> {
    let account = user(state, tenant, id).await?;
    let removed = state.store.remove_keys(&account.id).await?;
    renew(state).await;
    Ok(removed)
}

pub(crate) async fn passkeys(state: &State, tenant: &str, id: &str) -> Result<Vec<Passkey>, Fault> {
    let account = user(state, tenant, id).await?;
    Ok(state.store.passkeys_of(&account.id).await?)
}

/// Every passkey of an account, such as one that a thief added. Ends every session
/// too: one of them may have begun with it. Gives how many there were. Works with
/// `passkeys` off in the settings, for those that were added before.
pub(crate) async fn remove_passkeys(state: &Arc<State>, tenant: &str, id: &str) -> Result<i64, Fault> {
    let account = user(state, tenant, id).await?;
    let gone = state.store.remove_passkeys(tenant, &account.id, keep_until(state)).await?;
    let gone = gone.ok_or(Fault::NotFound)?;
    ended(state, &account.id, gone.epoch);
    if gone.passkeys > 0 {
        notices::changed(state, &account, Change::PasskeysRemovedByAdmin);
    }
    Ok(gone.passkeys)
}

/// Counts for tokens issued from now on, and for API keys within 5 seconds.
pub(crate) async fn set_permissions(
    state: &State,
    tenant: &str,
    id: &str,
    permissions: &[String],
) -> Result<(), Fault> {
    let permissions = checked(permissions)?;
    if !state.store.set_permissions(tenant, id, &permissions).await? {
        return Err(Fault::NotFound);
    }
    renew(state).await;
    Ok(())
}

/// Off: no login, the sessions and access tokens end, the keys stop, and the
/// stored roles go; switching on again does not bring them back.
pub(crate) async fn set_enabled(state: &State, tenant: &str, id: &str, enabled: bool) -> Result<(), Fault> {
    if enabled {
        if !state.store.enable(tenant, id).await? {
            return Err(Fault::NotFound);
        }
    } else {
        let found = state.store.disable(tenant, id, keep_until(state), state.members.as_deref()).await?;
        let epoch = found.ok_or(Fault::NotFound)?;
        ended(state, id, epoch);
    }
    renew(state).await;
    Ok(())
}

pub(crate) async fn delete(state: &State, tenant: &str, id: &str) -> Result<(), Fault> {
    if !state.store.delete_account(tenant, id, keep_until(state), state.members.as_deref()).await? {
        return Err(Fault::NotFound);
    }
    ended(state, id, i64::MAX);
    renew(state).await;
    Ok(())
}

/// Switches two-step login off for a person who is locked out, or whose secret a
/// thief made.
/// Ends every session too, so whoever switched it on is out. API keys and
/// passkeys stay. Not an error when it was off already. Works with `totp = false`,
/// for those who turned it on before.
pub(crate) async fn stop_two_step(state: &Arc<State>, tenant: &str, id: &str) -> Result<(), Fault> {
    let account = user(state, tenant, id).await?;
    let stopped = state.store.stop_two_step(tenant, &account.id, keep_until(state)).await?;
    let stopped = stopped.ok_or(Fault::NotFound)?;
    ended(state, &account.id, stopped.epoch);
    if stopped.was_on {
        notices::changed(state, &account, Change::TwoStepOffByAdmin);
    }
    Ok(())
}
