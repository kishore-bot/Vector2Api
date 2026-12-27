//! The services for other Rust modules (webhooks, mail, notify). Their jobs have
//! names such as `mail/send`, which no Python method can have. A module takes its
//! own jobs, runs them and says how each ended; the leases, the tries, the pauses
//! and the dead letters are the same as for the jobs of the app.
//!
//! - `jobs.put/1` `[name, input BYTES, after, key or NULL, tenant or NULL,
//!   user or NULL, permissions LIST, retries, priority, transaction or NULL]` -> id
//! - `jobs.take/1` `[names LIST, many, seconds]` -> `[id, token, attempt,
//!   tenant or NULL, user or NULL, permissions, input BYTES]` for each
//! - `jobs.renew/1` `[id, token, seconds]` -> BOOL, false: the lease is lost
//! - `jobs.finish/1` `[id, token, "done" | "retry" | "dead", class, text]` -> BOOL

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::add::{NewJob, add};
use crate::core::Core;
use crate::duration::seconds;
use crate::ids;
use crate::run::judge::{Rules, pause};
use crate::run::port::{Claim, End};
use crate::run::tick::move_on;
use crate::store::claim::{LOOK, PEEK};
use crate::store::tables::{ID, LEFT, TRIES};

const MOST_TAKEN: i64 = 100;

fn refused(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

/// NULL or a text.
pub(crate) fn optional<'a>(args: &Args<'a>, index: usize) -> Result<Option<&'a str>, Error> {
    if args.is_null(index) { Ok(None) } else { args.text(index).map(Some) }
}

/// NULL or a transaction number.
pub(crate) fn transaction(args: &Args<'_>, index: usize) -> Result<Option<i64>, Error> {
    if args.is_null(index) { Ok(None) } else { args.int(index).map(Some) }
}

fn module_name(name: &str) -> Result<(), Error> {
    let part = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
    match name.split_once('/') {
        Some((module, job)) if name.len() <= 160 && part(module) && part(job) => Ok(()),
        _ => Err(refused(format!("the job of a module is named module/job, not {name}"))),
    }
}

pub(crate) fn texts(args: &Args<'_>, index: usize) -> Result<Vec<String>, Error> {
    let list = args.list(index)?;
    (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect()
}

fn put_job(args: &Args<'_>) -> Result<(NewJob, Option<i64>), Error> {
    let name = args.text(0)?;
    module_name(name)?;
    let delay = args.to_val();
    let after = match &delay {
        Val::List(items) => items.get(2).filter(|value| **value != Val::Null).map_or(Some(0.0), seconds),
        _ => None,
    };
    let retries = args.int(7)?;
    let priority = args.int(8)?;
    if !(0..=20).contains(&retries) || !(-100..=100).contains(&priority) {
        return Err(refused("retries are from 0 to 20 and the priority from -100 to 100"));
    }
    let job = NewJob {
        name: name.to_owned(),
        tenant: optional(args, 4)?.unwrap_or_default().to_owned(),
        user: optional(args, 5)?.unwrap_or_default().to_owned(),
        permissions: texts(args, 6)?,
        // The module runs its own jobs, so no run of the app comes from this row.
        limited: true,
        input: args.bytes(1)?.to_vec(),
        after: after.ok_or_else(|| refused("after is a time such as \"10m\""))?,
        key: optional(args, 3)?.map(str::to_owned),
        tries: retries + 1,
        priority,
        scheduled: false,
        binary: true,
        id: None,
        internal: false,
    };
    Ok((job, transaction(args, 9)?))
}

pub(crate) fn put(call: Call<std::sync::Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| put_job(&args));
    Box::pin(async move {
        let (job, transaction) = asked?;
        Ok(Reply::Value(Val::Text(add(&core, transaction, job).await?)))
    })
}

async fn taken(core: &Core, names: Vec<String>, many: i64, lease: i64) -> Result<Vec<Val>, Error> {
    // A module takes also when this process runs no jobs of the app.
    move_on(core).await?;
    let rows = core.run(LOOK, &[names.into(), many.into()]).await?.rows()?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.get(ID)?;
        let token = ids::token()?;
        let claim = match core.take_one(&id, None, &token, lease).await {
            Ok(claim) => claim,
            // What is claimed already must reach the caller, or it waits out its lease.
            Err(error) if !found.is_empty() => {
                core.warn(&format!("jobs: job {id} could not be taken ({})", error.code()));
                break;
            }
            Err(error) => return Err(error),
        };
        if let Claim::Job(job) = claim {
            let text = |text: String| if text.is_empty() { Val::Null } else { Val::Text(text) };
            found.push(Val::list([
                Val::Text(job.id),
                Val::Text(token),
                Val::Int(job.tries - job.left),
                text(job.tenant),
                text(job.user),
                Val::list(job.permissions.into_iter().map(Val::Text)),
                Val::Bytes(job.input),
            ]));
        }
    }
    Ok(found)
}

fn take_args(args: &Args<'_>) -> Result<(Vec<String>, i64, i64), Error> {
    let names = texts(args, 0)?;
    for name in &names {
        module_name(name)?;
    }
    let (many, lease) = (args.int(1)?, args.int(2)?);
    if names.is_empty() || !(1..=MOST_TAKEN).contains(&many) || !(1..=86400).contains(&lease) {
        return Err(refused("take 1 to 100 jobs of at least one name, with a lease of 1 to 86400 seconds"));
    }
    Ok((names, many, lease))
}

pub(crate) fn take(call: Call<std::sync::Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| take_args(&args));
    Box::pin(async move {
        let (names, many, lease) = asked?;
        Ok(Reply::Value(Val::List(taken(&core, names, many, lease).await?)))
    })
}

pub(crate) fn renew(call: Call<std::sync::Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((args.text(0)?.to_owned(), args.text(1)?.to_owned(), args.int(2)?)));
    Box::pin(async move {
        let (id, token, lease) = asked?;
        Ok(Reply::Value(Val::Bool(core.renew_lease(&id, &token, lease.clamp(1, 86400)).await?)))
    })
}

struct Finish {
    id: String,
    token: String,
    outcome: String,
    class: String,
    text: String,
}

async fn finished(core: &Core, finish: Finish) -> Result<bool, Error> {
    let class: String = finish.class.chars().filter(|c| *c != '\0').take(128).collect();
    let text: String = finish.text.chars().filter(|c| *c != '\0').take(300).collect();
    let end = match finish.outcome.as_str() {
        "done" => End::Done,
        "dead" => End::Dead { class, text },
        "retry" => {
            let rows = core.run(PEEK, &[finish.id.as_str().into()]).await?.rows()?;
            let Some(row) = rows.first() else { return Ok(false) };
            if row.get::<i64>(LEFT)? > 0 {
                let used = row.get::<i64>(TRIES)? - row.get::<i64>(LEFT)?;
                let after = pause(Rules::of(&core.settings), used, ids::fraction());
                End::Again { after, back: false, unran: false, error: Some((class, text)) }
            } else {
                End::Dead { class, text }
            }
        }
        _ => return Err(refused("the outcome is done, retry or dead")),
    };
    core.end_try(&finish.id, &finish.token, &end, None).await
}

pub(crate) fn finish(call: Call<std::sync::Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        Ok(Finish {
            id: args.text(0)?.to_owned(),
            token: args.text(1)?.to_owned(),
            outcome: args.text(2)?.to_owned(),
            class: args.text(3)?.to_owned(),
            text: args.text(4)?.to_owned(),
        })
    });
    Box::pin(async move { Ok(Reply::Value(Val::Bool(finished(&core, asked?).await?))) })
}
