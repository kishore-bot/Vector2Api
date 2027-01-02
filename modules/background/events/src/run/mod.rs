//! The loops of one process: giving places, running listeners, regular work.

mod end;
mod judge;
mod one;
mod runner;
mod tick;

use std::sync::Arc;
use std::time::Duration;

use v2_db_use::{Reason, reason};
use v2_sdk::{AsyncHost, Call, Error, Reply, Work};

pub(crate) use end::{End, Keyed, claim, finish, release};
pub(crate) use judge::pause;
pub(crate) use tick::move_on;

use crate::core::Core;
use crate::sequence::{COUNTER_ROW, place};
use crate::store::{MARK, NEW};

/// The pause right after an event was stored: it is seen when its transaction
/// commits.
const SHORTEST: Duration = Duration::from_millis(10);

/// `prepare`: the tables reach the database module before anything else uses it.
pub(crate) fn load(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Nothing)
    })
}

/// Gives places until the app stops. It runs in every process, also with
/// `workers = 0`, so that events of that process are not left to others.
async fn places(core: Arc<Core>, host: AsyncHost) {
    let longest = Duration::from_millis(core.settings.poll_ms);
    let stop = host.stopping();
    tokio::pin!(stop);
    let mut wait = SHORTEST;
    loop {
        let placed = match core.registry().await {
            Ok(registry) => place(&core, registry).await,
            Err(error) => Err(error),
        };
        match placed {
            Ok(0) => {}
            Ok(_) => {
                core.ready.notify_one();
                core.placed.notify_waiters();
                wait = SHORTEST;
                continue;
            }
            Err(error) => {
                let message = format!("events: new events could not be placed ({}), it is tried again", error.code());
                core.warn_rarely("place", &message);
            }
        }
        tokio::select! {
            biased;
            () = &mut stop => return,
            () = core.stored.notified() => wait = SHORTEST,
            () = tokio::time::sleep(wait) => wait = (wait * 2).min(longest),
        }
    }
}

/// One cheap read. The `Err` says what to do about tables that cannot be read.
pub(crate) async fn tables(core: &Core) -> Result<(), Error> {
    let look = async {
        core.run(MARK, &[COUNTER_ROW.into()]).await?;
        // The newest column: without it the app would start and then refuse every event.
        core.run(NEW, &[1.into(), core.service()]).await.map(drop)
    };
    look.await.map_err(|error| {
        let what = match reason(&error) {
            Reason::Busy => "the database cannot be reached; check that it runs and the [db] settings",
            _ => "the tables cannot be read; run `vector2 migrate` to make them",
        };
        Error::failed("not_ready", format!("events: {what} ({})", error.code()))
    })
}

async fn start(call: &Call<Arc<Core>>) -> Result<(), Error> {
    let core = Arc::clone(call.instance());
    core.store.load().await?;
    // Missing tables stop the start with what to run.
    tables(&core).await?;
    let registry = Arc::clone(core.registry().await?);
    if !registry.listeners().is_empty() {
        core.engine_work()?;
        if core.settings.workers == 0 {
            core.warn("events: [events] workers is 0, so the listeners do not run in this process");
        }
    }
    if core.started.set(()).is_ok() {
        let host = call.host().clone();
        call.background(places(Arc::clone(&core), host.clone()))?;
        call.background(tick::tick(Arc::clone(&core), host.stopping()))?;
        if core.settings.workers > 0 && !registry.listeners().is_empty() {
            call.background(runner::run(Arc::clone(&core), registry, host))?;
        }
    }
    Ok(())
}

/// `ready`: before the port is open.
pub(crate) fn ready(call: Call<Arc<Core>>) -> Work {
    Box::pin(async move {
        start(&call).await?;
        Ok(Reply::Nothing)
    })
}
