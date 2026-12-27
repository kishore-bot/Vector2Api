//! The regular work: delayed jobs that are due, leases that ended, schedules,
//! the removal of old rows and the report of names that no code has. Every step is
//! safe to run on many workers and machines at once.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, sleep};
use v2_db_use::{Row, Time};
use v2_sdk::Error;

use crate::core::Core;
use crate::registry::Registry;
use crate::run::schedules::Schedules;
use crate::state::{DEAD, DONE};
use crate::store::tables::NAME;
use crate::store::upkeep::{CLEAN, CRASHED_AGAIN, CRASHED_DEAD, DUE, SLOT, STALE, UNKNOWN};

const BLOCK: i64 = 500;
/// The most blocks in one go, so that one step cannot hold up the others.
const BLOCKS: usize = 20;
const EVERY: Duration = Duration::from_millis(500);
const CLEAN_EVERY: Duration = Duration::from_secs(60);
const REPORT_EVERY: Duration = Duration::from_secs(300);
/// How long a job of another module may wait before it is said, in microseconds.
const STALE_AFTER: i64 = 3600 * 1_000_000;

/// The places of each name. A name that runs less at once now keeps the rows of
/// more places; the claim looks only at the first ones.
async fn slots(core: &Core, jobs: &Registry) -> Result<(), Error> {
    for job in jobs.jobs() {
        for number in 0..job.concurrency {
            core.run(SLOT, &[job.name.as_str().into(), number.into()]).await?;
        }
    }
    Ok(())
}

/// Runs a step block by block until it has no more.
async fn blocks(core: &Core, fun: v2_db_use::Fun, args: &[v2_db_use::Param]) -> Result<i64, Error> {
    let mut all = 0;
    for _ in 0..BLOCKS {
        let changed = core.run(fun, args).await?.count()?;
        all += changed;
        if changed < BLOCK {
            break;
        }
    }
    Ok(all)
}

pub(crate) async fn move_on(core: &Core) -> Result<(), Error> {
    if blocks(core, DUE, &[BLOCK.into()]).await? > 0 {
        core.wake.notify_one();
    }
    let pause = core.settings.retry_base;
    let crashed = blocks(core, CRASHED_AGAIN, &[BLOCK.into(), pause.into()]).await?;
    let dead = blocks(core, CRASHED_DEAD, &[BLOCK.into()]).await?;
    if crashed + dead > 0 {
        core.warn(&format!("jobs: {crashed} leases ended and are tried again, {dead} had no try left and are dead"));
    }
    Ok(())
}

async fn clean(core: &Core) -> Result<(), Error> {
    for (state, keep, what) in [(DONE, core.settings.keep, "done"), (DEAD, core.settings.keep_dead, "dead")] {
        let removed = blocks(core, CLEAN, &[i64::from(state).into(), (-keep).into(), BLOCK.into()]).await?;
        if removed > 0 && state == DEAD {
            core.warn(&format!("jobs: removed {removed} {what} jobs older than [jobs] keep_dead"));
        }
    }
    Ok(())
}

/// How many rows there are of each name.
fn counted(rows: &[Row]) -> Result<HashMap<String, usize>, Error> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in rows {
        *counts.entry(row.get(NAME)?).or_default() += 1;
    }
    Ok(counts)
}

/// A job that nothing takes stays, and is said.
async fn report(core: &Core, jobs: &Registry) -> Result<(), Error> {
    let known: Vec<String> = jobs.names().cloned().collect();
    // An empty list would be refused by some databases; no job is named "".
    let known = if known.is_empty() { vec![String::new()] } else { known };
    let rows = core.run(UNKNOWN, &[known.into(), BLOCK.into()]).await?.rows()?;
    for (name, count) in counted(&rows)? {
        core.warn(&format!(
            "jobs: at least {count} waiting jobs are named {name}, which the code does not have. They stay. \
             Bring the job back or name it in aliases."
        ));
    }
    let before = Time(Time::now().0.saturating_sub(STALE_AFTER));
    let rows = core.run(STALE, &[before.into(), BLOCK.into()]).await?.rows()?;
    for (name, count) in counted(&rows)? {
        core.warn(&format!(
            "jobs: at least {count} jobs named {name} wait for over an hour. No module takes them: \
             install the module again, or drop them with `vector2 jobs drop`."
        ));
    }
    Ok(())
}

/// Runs until `stop` ends or it is dropped. A round that began is finished.
pub(crate) async fn tick(core: Arc<Core>, jobs: Arc<Registry>, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let said = |step: &'static str, result: Result<(), Error>| {
        if let Err(error) = result {
            core.warn_rarely(step, &format!("jobs: {step} failed ({}), it is tried again", error.code()));
        }
    };
    let mut slots_made = false;
    let mut schedules = Schedules::new(&jobs);
    let (mut cleaned, mut reported): (Option<Instant>, Option<Instant>) = (None, None);
    loop {
        if !slots_made {
            let made = slots(&core, &jobs).await;
            slots_made = made.is_ok();
            said("making the places of the jobs", made);
        }
        said("moving due jobs", move_on(&core).await);
        said("the schedules", schedules.run(&core, Time::now().0).await);
        if cleaned.is_none_or(|at| at.elapsed() >= CLEAN_EVERY) {
            cleaned = Some(Instant::now());
            said("removing old jobs", clean(&core).await);
        }
        if reported.is_none_or(|at| at.elapsed() >= REPORT_EVERY) {
            reported = Some(Instant::now());
            said("looking for jobs that nothing takes", report(&core, &jobs).await);
        }
        tokio::select! {
            () = &mut stop => return,
            () = sleep(EVERY) => {}
        }
    }
}
