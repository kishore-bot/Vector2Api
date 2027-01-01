//! `auth.rights/1`: `[tenant TEXT, user TEXT]` -> the permissions that the account
//! has directly (`set_permissions`), read from the database at this moment, or
//! NULL when the tenant has no such account. An account that is switched off or
//! not confirmed has an empty list. A read that fails is `E_UNAVAILABLE`, never
//! an empty list and never the old one.
//!
//! For work that runs later than its request: the engine must let such a run keep
//! no direct permission that is not in this list.

use std::sync::Arc;

use v2_sdk::{Call, Error, Level, Reply, Val, Work};

use crate::flows::outside::PROGRAM;
use crate::state::State;

/// `None`: no account of this id in this tenant.
pub(crate) async fn direct(state: &State, tenant: &str, user: &str) -> Result<Option<Vec<String>>, Error> {
    if user.starts_with(PROGRAM) {
        return Ok(state.outside.rights(tenant, user));
    }
    let found = state.store.account(user).await.map_err(|error| {
        (state.log)(Level::Error, &format!("login: the rights of an account cannot be read: {error:?}"));
        Error::refused("E_UNAVAILABLE", "the rights of the account cannot be read now")
    })?;
    Ok(found.filter(|account| account.tenant == tenant).map(|account| match account.active() {
        true => account.permissions,
        false => Vec::new(),
    }))
}

pub(crate) fn rights(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let found = direct(state, args.text(0)?, args.text(1)?).await?;
        let answer = found.map_or(Val::Null, |names| Val::list(names.into_iter().map(Val::from)));
        Ok(Reply::Value(answer))
    })
}
