//! `jobs.load/1` and `jobs.ready/1`, which the engine calls at the start.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use v2_db_use::{Reason, reason};
use v2_sdk::{Call, Error, Reply, Work};

use crate::core::Core;
use crate::run;
use crate::store::batches::BATCH_GET;
use crate::store::claim::PEEK;
use crate::store::sagas::SAGA_GET;

/// `prepare`: the tables reach the database module before anything else uses it.
pub(crate) fn load(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Nothing)
    })
}

/// Tells the command that waits for the runner that it is gone.
struct Ended(Arc<Core>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.ended.notify_one();
    }
}

async fn peek(core: &Core) -> Result<(), Error> {
    let none = ["00000000-0000-4000-8000-000000000000".into()];
    core.run(PEEK, &none).await?;
    core.run(BATCH_GET, &none).await?;
    core.run(SAGA_GET, &none).await.map(drop)
}

/// One cheap read. The `Err` says what to do about tables that cannot be read.
pub(crate) async fn tables(core: &Core) -> Result<(), Error> {
    peek(core).await.map_err(|error| {
        let what = match reason(&error) {
            Reason::Busy => "the database cannot be reached; check that it runs and the [db] settings",
            _ => "the tables cannot be read; run `vector2 migrate` to make them",
        };
        Error::failed("not_ready", format!("jobs: {what} ({})", error.code()))
    })
}

/// Checks the options of every job and starts the runner of this process.
async fn start(call: &Call<Arc<Core>>) -> Result<(), Error> {
    let core = Arc::clone(call.instance());
    core.store.load().await?;
    // Missing tables stop the start with what to run.
    tables(&core).await?;
    let jobs = Arc::clone(core.registry().await?);
    // In a test the jobs wait for `run_jobs`.
    if v2_sdk::test::on() {
        core.engine_work()?;
        return Ok(());
    }
    let places = core.settings.workers;
    if places == 0 {
        if !jobs.jobs().is_empty() {
            core.warn("jobs: [jobs] workers is 0, so jobs are stored here and run only by `vector2 jobs run`");
        }
        return Ok(());
    }
    core.engine_work()?;
    if core.started.set(()).is_ok() {
        core.places.store(places, Ordering::Relaxed);
        let ended = Ended(Arc::clone(&core));
        let host = call.host().clone();
        call.background(async move {
            run::serve(Arc::clone(&ended.0), jobs, host).await;
        })?;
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
