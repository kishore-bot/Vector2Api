//! `roles.person_export/1` and `roles.person_erase/1`, for the module
//! `userdata`.

use std::sync::Arc;

use v2_sdk::{Call, Error, Work};
use v2_userdata_contract::{Ask, Removed, erase_reply, export, export_reply, read_args};

use super::State;
use super::leaving::kept;
use crate::leave;
use crate::store::db::DbStore;
use crate::store::person::SOURCES;

pub(crate) fn person_export(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(|args| read_args(&args));
    Box::pin(async move {
        let ask = asked?;
        let store = kept(&state).await.map_err(|fault| state.said(&fault))?;
        let (parts, next) = match store {
            Some(store) => export(store.database(), SOURCES, &ask).await?,
            None => (Vec::new(), None),
        };
        Ok(export_reply(parts, next))
    })
}

/// The memberships that there are now.
async fn memberships(store: &DbStore, ask: &Ask) -> Result<i64, Error> {
    let mut ask = ask.clone();
    ask.after = None;
    let mut found = 0;
    loop {
        let (parts, next) = export(store.database(), &SOURCES[..1], &ask).await?;
        found += parts.iter().map(|part| i64::try_from(part.rows.len()).unwrap_or(i64::MAX)).sum::<i64>();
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
        let Some(store) = kept(&state).await.map_err(|fault| state.said(&fault))? else {
            return Ok(erase_reply(Vec::new(), None));
        };
        let count = memberships(store, &ask).await?;
        leave::forget(store, &ask.tenant, &ask.user, None).await.map_err(|fault| state.said(&fault))?;
        Ok(erase_reply(vec![Removed { table: "role memberships".into(), count }], None))
    })
}
