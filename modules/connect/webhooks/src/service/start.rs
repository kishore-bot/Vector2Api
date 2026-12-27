//! `webhooks.load/1` and `webhooks.ready/1`, which the engine calls at the start.

use v2_sdk::{Call, Error, Reply, Work};

use crate::core::Shared;
use crate::runner;

/// `prepare`: the tables reach the database module.
pub(crate) fn load(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Nothing)
    })
}

/// `ready`: before the port is open.
pub(crate) fn ready(call: Call<Shared>) -> Work {
    Box::pin(async move {
        let core = call.instance().clone();
        let failed = |error: Error| {
            let why = format!("webhooks: {} Run `vector2 migrate` when the tables are missing", error.message());
            Error::failed("not_ready", why)
        };
        core.store.load().await.map_err(failed)?;
        core.same_database().await.map_err(failed)?;
        if core.started.set(()).is_ok() {
            let (core, host) = (core.clone(), call.host().clone());
            call.background(async move { runner::serve(core, host.stopping()).await })?;
        }
        Ok(Reply::Nothing)
    })
}
