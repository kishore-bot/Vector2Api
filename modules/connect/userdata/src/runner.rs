//! Runs the confirmed erases, one job each. The job holds only the id of the
//! request and no user, so the erase of the jobs of the person never meets it.

use std::future::Future;
use std::time::{Duration, Instant};

use v2_db_use::Row;
use v2_sdk::{Error, Growing, Reply, Val};

use crate::core::{Core, Shared};
use crate::errors::odd;
use crate::report::Report;
use crate::service::hash;
use crate::store::{AFTER, END, HIDE, ID, ONE, PERSON, PLACE, REPORT, RUNNING, SAVE, STATE, TENANT};
use crate::walk::{Book, Progress, Ran, run};

const JOB: &str = "userdata/erase";
const LEASE: i64 = 120;
const RETRIES: i64 = 20;
/// The blocks of one try of a job, so that a long erase gives way.
const BLOCKS: usize = 500;
/// Before the next try when rows were left that cannot go yet, in seconds. Each try
/// looks at every place again.
const LATER: i64 = 60;
/// A run that did not move for this long gets a job again: its tries were used up.
const STALE: i64 = 900;
const LOOK_EVERY: Duration = Duration::from_secs(STALE as u64);
const IDLE: Duration = Duration::from_secs(2);
/// The longest wait after a fault of the database.
const AFTER_FAULT: Duration = Duration::from_secs(30);

/// Puts the job of a request, to run in `after` seconds. A job that waits under
/// this id is not put twice.
pub(crate) async fn put(
    core: &Core,
    tenant: &str,
    id: &str,
    after: i64,
    transaction: Option<i64>,
) -> Result<(), Error> {
    let job = Val::list([
        Val::from(JOB),
        Val::Bytes(id.as_bytes().to_vec()),
        Val::Int(after),
        Val::from(id),
        Val::from(tenant),
        Val::Null,
        Val::list(std::iter::empty::<Val>()),
        Val::Int(RETRIES),
        Val::Int(0),
        transaction.map_or(Val::Null, Val::Int),
    ]);
    core.jobs.put.ask(job).await.map(drop)
}

/// The running requests that did not move for `still` seconds: their job is gone
/// or used up its tries.
async fn put_left(core: &Core, still: i64) -> Result<(), Error> {
    let mut cursor: Option<String> = None;
    loop {
        let (rows, next) = core.store.run(RUNNING, None, None, &[(-still).into(), cursor.into()]).await?.page()?;
        for row in &rows {
            put(core, &row.get::<String>(TENANT)?, &row.get::<String>(ID)?, 0, None).await?;
        }
        match next {
            Some(next) => cursor = Some(next),
            None => return Ok(()),
        }
    }
}

struct Held<'a> {
    core: &'a Core,
    id: &'a str,
    lease: Val,
}

impl Book for Held<'_> {
    async fn save(&self, progress: &Progress) -> Result<(), Error> {
        // Another worker has the job: stop, or both work on one request.
        if matches!(self.core.jobs.renew.ask(self.lease.clone()).await?, Reply::Value(Val::Bool(false))) {
            return Err(Error::failed("lease_lost", "the job of this erase has another worker now"));
        }
        let args = [
            self.id.into(),
            progress.place.as_str().into(),
            progress.after.clone().into(),
            progress.report.text().as_str().into(),
        ];
        self.core.store.run(SAVE, None, None, &args).await?.count().map(drop)
    }
}

async fn request(core: &Core, held: &Held<'_>, row: &Row) -> Result<Ran, Error> {
    let tenant: String = row.get(TENANT)?;
    let person: String = row.get(PERSON)?;
    let mut progress = Progress {
        place: row.get(PLACE)?,
        after: row.get(AFTER)?,
        report: Report::read(&row.get::<String>(REPORT)?),
    };
    let ran = run(core.holders()?, held, &tenant, &person, &mut progress, BLOCKS).await?;
    if ran == Ran::Done {
        let hashed = hash(&tenant, &person);
        let args = [tenant.as_str().into(), person.as_str().into(), hashed.as_str().into()];
        core.store.run(HIDE, None, None, &args).await?.count()?;
        let args = [held.id.into(), hashed.as_str().into(), progress.report.text().as_str().into()];
        core.store.run(END, None, None, &args).await?.count()?;
    }
    Ok(ran)
}

async fn work(core: &Core, job: &Taken, lease: Val) -> Result<Ran, Error> {
    let rows = core.store.run(ONE, None, None, &[job.request.as_str().into()]).await?.rows()?;
    match rows.first() {
        Some(row) if row.get::<String>(STATE)? == "running" => {
            let ran = request(core, &Held { core, id: &job.request, lease }, row).await?;
            // The next job first, so that there is no moment without one.
            let after = match ran {
                Ran::Done => return Ok(ran),
                Ran::More => 0,
                Ran::Later => LATER,
            };
            put(core, &row.get::<String>(TENANT)?, &job.request, after, None).await?;
            Ok(ran)
        }
        _ => Ok(Ran::Done),
    }
}

struct Taken {
    id: String,
    token: String,
    request: String,
}

fn taken(item: Val) -> Result<Taken, Error> {
    let Val::List(cells) = item else { return Err(odd("jobs.take/1")) };
    let Ok([id, token, _, _, _, _, input]) = <[Val; 7]>::try_from(cells) else { return Err(odd("jobs.take/1")) };
    match (id, token, input) {
        (Val::Text(id), Val::Text(token), Val::Bytes(input)) => {
            let request = String::from_utf8(input).map_err(|_| odd("jobs.take/1"))?;
            Ok(Taken { id, token, request })
        }
        _ => Err(odd("jobs.take/1")),
    }
}

/// Runs the work and renews the lease while one method of the app takes long.
/// None: another worker has the job now.
async fn leased(core: &Core, job: &Taken) -> Option<Result<Ran, Error>> {
    let lease = Val::list([Val::from(job.id.as_str()), Val::from(job.token.as_str()), Val::Int(LEASE)]);
    let running = work(core, job, lease.clone());
    tokio::pin!(running);
    loop {
        tokio::select! {
            ran = &mut running => return Some(ran),
            () = tokio::time::sleep(Duration::from_secs(LEASE as u64 / 3)) => {
                match core.jobs.renew.ask(lease.clone()).await {
                    Ok(Reply::Value(Val::Bool(false))) => return None,
                    Ok(_) => {}
                    Err(error) => core.warn(&format!("userdata: a lease was not renewed ({})", error.code())),
                }
            }
        }
    }
}

async fn one(core: &Core, job: Taken) {
    // Only codes are stored and logged: a message could name the person.
    let Some(ran) = leased(core, &job).await else { return };
    let (outcome, class) = match ran {
        // `More` and `Later` have put the next job, so waiting uses up no try.
        Ok(_) => ("done", String::new()),
        Err(error) => {
            core.warn(&format!("userdata: an erase failed ({}); it goes on later", error.code()));
            ("retry", error.code().to_owned())
        }
    };
    let finish = Val::list([
        Val::from(job.id.as_str()),
        Val::from(job.token.as_str()),
        Val::from(outcome),
        Val::Text(class),
        Val::from(""),
    ]);
    if let Err(error) = core.jobs.finish.ask(finish).await {
        core.warn(&format!("userdata: the end of a job was not stored ({}); it runs again", error.code()));
    }
}

async fn take(core: &Core) -> Result<Vec<Taken>, Error> {
    let args = Val::list([Val::list([Val::from(JOB)]), Val::Int(1), Val::Int(LEASE)]);
    match core.jobs.take.ask(args).await? {
        Reply::Value(Val::List(items)) => items.into_iter().map(taken).collect(),
        _ => Err(odd("jobs.take/1")),
    }
}

/// The runner of this process, until the app stops.
pub(crate) async fn serve(core: Shared, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let mut looked: Option<Instant> = None;
    let mut faults = Growing::up_to(AFTER_FAULT);
    loop {
        // At the start all open erases, then those that stand still.
        if looked.is_none_or(|at| at.elapsed() >= LOOK_EVERY) {
            let still = if looked.is_none() { 0 } else { STALE };
            looked = Some(Instant::now());
            if let Err(error) = put_left(&core, still).await {
                core.warn(&format!("userdata: open erases were not put again ({})", error.code()));
            }
        }
        // Looked at between the takes, never during one.
        tokio::select! {
            biased;
            () = &mut stop => return,
            () = std::future::ready(()) => {}
        }
        let found = take(&core).await;
        if found.is_ok() {
            faults.reset();
        }
        let pause = match found {
            Ok(found) if found.is_empty() => IDLE,
            Ok(found) => {
                for job in found {
                    one(&core, job).await;
                }
                continue;
            }
            Err(error) => {
                core.warn(&format!("userdata: jobs cannot be taken ({})", error.code()));
                faults.after_fault()
            }
        };
        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(pause) => {}
        }
    }
}
