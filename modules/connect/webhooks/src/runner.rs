//! Takes the delivery jobs of this process and runs some at once.

use std::future::Future;
use std::time::{Duration, Instant};

use tokio::task::JoinSet;
use v2_db_use::Time;
use v2_sdk::{Error, Reply, Val};

use crate::core::{Core, Shared};
use crate::db::{self, DELIVER};
use crate::deliver::Sending;
use crate::errors::{invalid, odd};

/// Seconds of a lease: far more than the longest delivery, which is 30.
const LEASE: i64 = 120;
const IDLE: Duration = Duration::from_secs(1);
const AFTER_FAULT: Duration = Duration::from_secs(30);
const CLEAN_EVERY: Duration = Duration::from_secs(3600);

struct Taken {
    id: String,
    token: String,
    tenant: String,
    input: Vec<u8>,
}

fn taken(item: Val) -> Result<Taken, Error> {
    let Val::List(cells) = item else { return Err(odd("jobs.take/1")) };
    let Ok([id, token, _attempt, tenant, _user, _permissions, input]) = <[Val; 7]>::try_from(cells) else {
        return Err(odd("jobs.take/1"));
    };
    match (id, token, tenant, input) {
        (Val::Text(id), Val::Text(token), Val::Text(tenant), Val::Bytes(input)) => {
            Ok(Taken { id, token, tenant, input })
        }
        _ => Err(odd("jobs.take/1")),
    }
}

/// `"delivery tries"`.
fn named(input: &[u8]) -> Option<(&str, i64)> {
    let (delivery, tries) = std::str::from_utf8(input).ok()?.split_once(' ')?;
    Some((delivery, tries.parse().ok()?))
}

async fn one(core: Shared, job: Taken) {
    let sending = Sending {
        repo: &*core,
        net: &core.net,
        sealer: &core.sealer,
        running: &core.running,
        per_endpoint: core.settings.per_endpoint,
    };
    let done = match named(&job.input) {
        Some((delivery, tries)) => sending.one(&job.tenant, delivery, tries, Time::now()).await,
        None => Err(invalid("a delivery job names no delivery")),
    };
    let (outcome, class, text) = match &done {
        Ok(()) => ("done", "", ""),
        Err(error) => ("retry", error.code(), error.message()),
    };
    let finish = Val::list([
        Val::from(job.id.as_str()),
        Val::from(job.token.as_str()),
        Val::from(outcome),
        Val::from(class),
        Val::from(text),
    ]);
    if let Err(error) = core.jobs.finish.ask(finish).await {
        core.warn(&format!("webhooks: the end of a job was not stored ({}); it runs again", error.code()));
    }
}

async fn take(core: &Core, many: usize) -> Result<Vec<Taken>, Error> {
    let args = Val::list([Val::list([Val::from(DELIVER)]), Val::Int(many as i64), Val::Int(LEASE)]);
    match core.jobs.take.ask(args).await? {
        Reply::Value(Val::List(items)) => items.into_iter().map(taken).collect(),
        _ => Err(odd("jobs.take/1")),
    }
}

/// The runner of this process. At a stop of the app it takes no new delivery and
/// returns when the running ones have stored their end.
pub(crate) async fn serve(core: Shared, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let mut running = JoinSet::new();
    let mut cleaned: Option<Instant> = None;
    loop {
        // Looked at between the takes, never during one.
        tokio::select! {
            biased;
            () = &mut stop => break,
            () = std::future::ready(()) => {}
        }
        while running.try_join_next().is_some() {}
        if cleaned.is_none_or(|at| at.elapsed() >= CLEAN_EVERY) {
            cleaned = Some(Instant::now());
            if let Err(error) = db::clean(&core, Time::now()).await {
                core.warn(&format!("webhooks: old rows were not removed ({})", error.code()));
            }
        }
        let free = core.settings.workers.saturating_sub(running.len());
        if free == 0 {
            tokio::select! {
                () = &mut stop => break,
                _ = running.join_next() => continue,
            }
        }
        match take(&core, free).await {
            Ok(found) if found.is_empty() => tokio::select! {
                () = &mut stop => break,
                () = tokio::time::sleep(IDLE) => {}
            },
            Ok(found) => {
                for job in found {
                    running.spawn_local(one(core.clone(), job));
                }
            }
            Err(error) => {
                core.warn(&format!("webhooks: deliveries cannot be taken ({})", error.code()));
                tokio::select! {
                    () = &mut stop => break,
                    () = tokio::time::sleep(AFTER_FAULT) => {}
                }
            }
        }
    }
    while running.join_next().await.is_some() {}
}
