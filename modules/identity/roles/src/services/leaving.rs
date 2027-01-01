//! The services for a user who leaves: `roles.forget/1` and `roles.forget_user/1`.

use std::sync::Arc;

use v2_sdk::{Call, Reply, Work};

use super::{State, asker};
use crate::fault::Fault;
use crate::leave;
use crate::store::db::DbStore;

/// The store, for an app that keeps roles in it. `None`: there are no stored
/// roles, so there is nothing to forget.
pub(super) async fn kept(state: &State) -> Result<Option<&DbStore>, Fault> {
    let (Some(engine), Some(store)) = (&state.engine, &state.store) else {
        return Ok(None);
    };
    if state.code.get().is_some() {
        return Ok(Some(store));
    }
    match engine.code().await? {
        None => Ok(None),
        Some(_) => Err(Fault::Unavailable("stored roles have not started yet. Try again".into())),
    }
}

/// Removes the memberships and, when that is committed, lets this worker see it.
pub(super) async fn forget_now(
    state: &State,
    tenant: &str,
    user: &str,
    transaction: Option<i64>,
) -> Result<(), Fault> {
    let ready = state.ready()?;
    let (code, table) = (ready.code, ready.engine);
    let unread = leave::forget_here(ready.store, &state.renewal, code, table, tenant, user, transaction).await?;
    if let Some(fault) = unread {
        (state.log)(&format!("roles: a change is stored, but the table could not be read: {fault:?}"));
    }
    Ok(())
}

/// `roles.forget/1` `[tenant, user, database entry, transaction or NULL]`, for the
/// module that owns the accounts. The transaction is used when it is on the entry
/// of the roles; else the roles change in one of their own, first, so a failure
/// leaves the account and at worst takes roles away.
pub(crate) fn forget(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let (tenant, user, entry) = (args.text(0)?, args.text(1)?, args.text(2)?);
        let transaction = if args.is_null(3) || entry != state.database { None } else { Some(args.int(3)?) };
        let done = async {
            if kept(state).await?.is_none() {
                return Ok(());
            }
            forget_now(state, tenant, user, transaction).await
        };
        done.await.map_err(|fault: Fault| state.said(&fault))?;
        Ok(Reply::Nothing)
    })
}

/// `roles.forget_user/1` `[asker, tenant or NULL, user]`.
pub(crate) fn forget_user(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let (state, args) = (call.instance(), call.args()?);
        let tenant = if args.is_null(1) { None } else { Some(args.text(1)?) };
        let user = args.text(2)?;
        let done = async {
            let ready = state.ready()?;
            let actor = asker(&ready, args).await?;
            leave::forget_user(ready.code, ready.store, actor.as_ref(), tenant, user).await?;
            if let Err(fault) = state.renewal.changed(ready.code, ready.store, ready.engine).await {
                (state.log)(&format!("roles: a change is stored, but the table could not be read: {fault:?}"));
            }
            Ok(())
        };
        done.await.map_err(|fault: Fault| state.said(&fault))?;
        Ok(Reply::Nothing)
    })
}
