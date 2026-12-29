//! `webhooks.load/1` and `webhooks.ready/1`, which the engine calls at the start.
//! `load` reads the `@webhook` methods, because the engine asks for their paths
//! before `ready`.

use v2_sdk::{Call, Error, Reply, Work};

use crate::core::{Core, Shared};
use crate::runner::{self, Queue};

/// `prepare`: the tables reach the database module, and the webhooks are planned.
pub(crate) fn load(call: Call<Shared>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        match core.declared().await {
            // A wrong webhook is kept, not raised: `vector2 migrate` runs `prepare`
            // too. A server start asks for the paths, which raises it.
            Ok(declared) => core.plan(declared),
            // The engine cannot say yet. `ready` looks again.
            Err(error) if error.code() == "unavailable" => {}
            Err(error) => return Err(error),
        }
        Ok(Reply::Nothing)
    })
}

/// A webhook that has no path would be silently missing, so the start stops.
async fn served(core: &Core) -> Result<(), Error> {
    if Core::planned(core)?.is_some() {
        return Ok(());
    }
    match core.declared().await {
        Ok(Ok(declared)) if declared.is_empty() => Ok(()),
        Ok(Err(why)) => Err(Error::refused("E_VALIDATION", why)),
        Err(error) => Err(error),
        Ok(Ok(declared)) => Err(Error::failed(
            "not_ready",
            format!(
                "webhooks: {} has no path, because this engine does not list marked methods before it makes the \
                 paths. Update vector2api",
                declared[0].name
            ),
        )),
    }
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
        served(&core).await?;
        if core.started.set(()).is_ok() {
            let incoming = core.hooks().is_some_and(|plan| plan.hooks().next().is_some());
            // Each direction has its own places: a slow method stops no delivery.
            for queue in [Some(Queue::Out), incoming.then_some(Queue::In)].into_iter().flatten() {
                let (core, host) = (core.clone(), call.host().clone());
                call.background(async move { runner::serve(core, queue, host.stopping()).await })?;
            }
        }
        Ok(Reply::Nothing)
    })
}
