//! Makes the runs of scheduled jobs: one for each time, over all workers and
//! machines. The time of the next run is a row; the worker that moves it on, in
//! the same transaction as it adds the run, is the only one that adds it. The
//! time that counts is the clock of the database.

use std::collections::HashMap;

use v2_db_use::Time;
use v2_sdk::Error;

use crate::add::{NewJob, add};
use crate::core::Core;
use crate::registry::{Job, Registry};
use crate::schedule::Schedule;
use crate::store::tables::{NEXT_AT, SEEN, SPEC};
use crate::store::upkeep::{ACTIVE, SCHEDULE_MOVE, SCHEDULE_PUT, SCHEDULE_RESET};

/// The longest a next time is trusted before the row is read again.
const TRUSTED: i64 = 60 * 1_000_000;

pub(crate) struct Schedules {
    jobs: Vec<(Job, Schedule)>,
    /// When to read the row of a name again, on the clock of this machine.
    look_at: HashMap<String, i64>,
}

impl Schedules {
    pub(crate) fn new(registry: &Registry) -> Self {
        let jobs = registry
            .jobs()
            .iter()
            .filter_map(|job| job.schedule.clone().map(|schedule| (job.clone(), schedule)))
            .collect();
        Self { jobs, look_at: HashMap::new() }
    }

    /// `now` is the clock of this machine, in microseconds.
    pub(crate) async fn run(&mut self, core: &Core, now: i64) -> Result<(), Error> {
        let mut failed = Ok(());
        for (job, schedule) in &self.jobs {
            if self.look_at.get(&job.name).is_some_and(|at| now < *at) {
                continue;
            }
            // One schedule that fails does not hold up the others.
            match look(core, job, schedule, now).await {
                Ok(wait) => {
                    self.look_at.insert(job.name.clone(), now.saturating_add(wait.clamp(0, TRUSTED)));
                }
                Err(error) => failed = Err(error),
            }
        }
        failed
    }
}

/// Adds the runs that are due. Gives the microseconds until the next one.
async fn look(core: &Core, job: &Job, schedule: &Schedule, machine: i64) -> Result<i64, Error> {
    let none = || Error::failed("E_VALIDATION", format!("the schedule of {} has no next time", job.name));
    let name = job.name.as_str();
    let first = schedule.next_after(machine).ok_or_else(none)?;
    let args = [name.into(), schedule.spec.as_str().into(), Time(first).into()];
    let (row, _) = core.run(SCHEDULE_PUT, &args).await?.put()?;
    let stored: String = row.get(SPEC)?;
    let next: Time = row.get(NEXT_AT)?;
    // Both the new row and the one that was there hold the clock of this call.
    // In a test the clock of this machine is the moved one, and a database on a
    // server does not move with it.
    let seen = row.get::<Option<Time>>(SEEN)?.filter(|_| !v2_sdk::test::on());
    let now = seen.map_or(machine, |seen| seen.0);
    if stored != schedule.spec {
        let fresh = schedule.next_after(now).ok_or_else(none)?;
        let args = [name.into(), stored.into(), schedule.spec.as_str().into(), Time(fresh).into()];
        core.run(SCHEDULE_RESET, &args).await?;
        return Ok(fresh.saturating_sub(now));
    }
    if next.0 > now {
        return Ok(next.0 - now);
    }
    let (runs, after) = schedule.due(next.0, now).ok_or_else(none)?;
    make(core, job, schedule, next, &runs, Time(after)).await?;
    Ok(after.saturating_sub(now))
}

/// Moves the next time on and adds the runs, or neither.
async fn make(
    core: &Core,
    job: &Job,
    schedule: &Schedule,
    was: Time,
    runs: &[i64],
    next: Time,
) -> Result<(), Error> {
    let name = job.name.as_str();
    let transaction = core.begin().await?;
    let moved = transaction.run(SCHEDULE_MOVE, None, &[name.into(), was.into(), next.into()]).await?.count()?;
    if moved == 0 {
        // Another worker did it.
        return transaction.rollback().await;
    }
    let active = transaction.run(ACTIVE, None, &[name.into()]).await?.count()?;
    for _ in 0..schedule.allowed(runs.len(), active) {
        let run = NewJob {
            name: job.name.clone(),
            tenant: String::new(),
            user: String::new(),
            permissions: Vec::new(),
            limited: false,
            input: b"{}".to_vec(),
            after: 0.0,
            key: None,
            tries: job.retries + 1,
            priority: job.priority,
            scheduled: true,
            binary: false,
            id: None,
            internal: false,
        };
        add(core, Some(transaction.id()), run).await?;
    }
    transaction.commit().await
}
