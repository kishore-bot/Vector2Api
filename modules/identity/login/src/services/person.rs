//! `login.person_export/1` and `login.person_erase/1`, for the module
//! `userdata`. An erase is the deletion of the account, as `login.delete/1` does
//! it: sessions, keys, factors, codes and role memberships go, and tokens end.

use std::sync::Arc;

use v2_sdk::{Call, Error, Reply, Work};
use v2_userdata_contract::{Ask, Removed, erase_reply, export, export_reply, read_args};

use crate::fault::Fault;
use crate::flows::admin;
use crate::state::State;
use crate::store::db::person::SOURCES;

/// The account, only when it is one of this tenant.
async fn there(state: &State, ask: &Ask) -> Result<bool, Error> {
    let account = state.store.account(&ask.user).await;
    let account = account.map_err(|_| Error::failed("login", "the account could not be read"))?;
    Ok(account.is_some_and(|account| account.tenant == ask.tenant))
}

pub(crate) fn person_export(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(|args| read_args(&args));
    Box::pin(async move {
        let ask = asked?;
        let (parts, next) = match state.store.database() {
            Some(database) if there(&state, &ask).await? => export(database, SOURCES, &ask).await?,
            _ => (Vec::new(), None),
        };
        Ok(export_reply(parts, next))
    })
}

/// The rows of each table that goes with the account.
async fn counted(state: &State, ask: &Ask) -> Result<Vec<Removed>, Error> {
    let Some(database) = state.store.database() else { return Ok(Vec::new()) };
    let mut found: Vec<Removed> = Vec::new();
    let mut ask = ask.clone();
    ask.after = None;
    loop {
        let (parts, next) = export(database, SOURCES, &ask).await?;
        for part in parts.into_iter().filter(|part| part.kept.is_empty()) {
            let count = i64::try_from(part.rows.len()).unwrap_or(i64::MAX);
            match found.iter_mut().find(|one| one.table == part.table) {
                Some(one) => one.count += count,
                None => found.push(Removed { table: part.table, count }),
            }
        }
        match next {
            Some(next) => ask.after = Some(next),
            None => return Ok(found),
        }
    }
}

pub(crate) fn person_erase(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(|args| read_args(&args));
    Box::pin(async move {
        let ask = asked?;
        if !there(&state, &ask).await? {
            return Ok::<Reply, Error>(erase_reply(Vec::new(), None));
        }
        let removed = counted(&state, &ask).await?;
        match admin::delete(&state, &ask.tenant, &ask.user).await {
            // Another block was first.
            Ok(()) | Err(Fault::NotFound) => Ok(erase_reply(removed, None)),
            Err(_) => Err(Error::failed("login", "the account could not be deleted")),
        }
    })
}
