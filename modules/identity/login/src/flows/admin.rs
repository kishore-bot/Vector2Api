//! What the app's own code does with accounts: create, permissions, off, delete.
//! The tenant is the one of the request that runs, or given by the app outside a
//! request. Nothing here trusts a value of a client.

use crate::fault::Fault;
use crate::flows::api_keys::renew;
use crate::flows::sign_up::account;
use crate::flows::{Caller, full_account};
use crate::rules::{password, permission, tenant, username};
use crate::secret::Secret;
use crate::state::State;
use crate::store::Account;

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

/// Off: no login, the sessions end, the keys stop.
pub(crate) async fn set_enabled(state: &State, tenant: &str, id: &str, enabled: bool) -> Result<(), Fault> {
    if !state.store.set_enabled(tenant, id, enabled).await? {
        return Err(Fault::NotFound);
    }
    renew(state).await;
    Ok(())
}

pub(crate) async fn delete(state: &State, tenant: &str, id: &str) -> Result<(), Fault> {
    if !state.store.delete_account(tenant, id).await? {
        return Err(Fault::NotFound);
    }
    renew(state).await;
    Ok(())
}
