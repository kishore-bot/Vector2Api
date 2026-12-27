//! One try of one delivery: run the listener, renew its lease meanwhile, and
//! store how it ended.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, sleep, timeout};
use v2_db_use::Row;
use v2_sdk::{Error, Reply, Val};

use crate::core::Core;
use crate::registry::Listener;
use crate::run::end::{End, finish};
use crate::run::judge::{Tried, judge};
use crate::store::*;

/// How long the engine gets to end a try at its deadline before the runner does.
const MARGIN: i64 = 5;

struct Claimed {
    id: String,
    event: String,
    listener: String,
    name: String,
    tenant: String,
    key: String,
    data: String,
    depth: i64,
    attempt: i64,
    tries: i64,
    left: i64,
}

fn claimed(row: &Row) -> Result<Claimed, Error> {
    Ok(Claimed {
        id: row.get(ID)?,
        event: row.get(EVENT)?,
        listener: row.get(LISTENER)?,
        name: row.get(NAME)?,
        tenant: row.get(TENANT)?,
        key: row.get(KEY)?,
        data: row.get(DATA)?,
        depth: row.get(DEPTH)?,
        attempt: row.get(ATTEMPT)?,
        tries: row.get(TRIES)?,
        left: row.get(LEFT)?,
    })
}

/// The arguments of `engine.work/1`: the tenant of the row, no user, no
/// permissions, and limited, so the listener can never do more than nobody.
fn call(listener: &Listener, job: &Claimed) -> Val {
    let input = format!("{{{}:{}}}", serde_json::Value::from(listener.param.as_str()), job.data);
    let tenant = if job.tenant.is_empty() { Val::Null } else { Val::from(job.tenant.as_str()) };
    Val::list([
        Val::Int(listener.number),
        tenant,
        Val::Null,
        Val::list(std::iter::empty::<Val>()),
        Val::Bytes(input.into_bytes()),
        Val::Int(listener.deadline),
        // `event_id()` of Python, and the depth of what the listener sends.
        Val::Text(format!("{}:{}", job.event, job.depth)),
        Val::Bool(true),
    ])
}

async fn work(core: &Core, args: Val) -> Result<(i64, Vec<u8>), Error> {
    let odd = || Error::failed("bad_answer", "engine.work/1 gave no [status, body]");
    let Reply::Value(Val::List(items)) = core.engine_work()?.ask(args).await? else {
        return Err(odd());
    };
    match <[Val; 2]>::try_from(items) {
        Ok([Val::Int(status), Val::Bytes(body)]) => Ok((status, body)),
        _ => Err(odd()),
    }
}

/// Renews the lease at a third of its time. Returns when it is lost.
async fn keep(core: &Core, id: &str, token: &str) {
    let lease = core.settings.lease;
    let whole = Duration::from_secs(lease.max(1) as u64);
    let mut end = Instant::now() + whole;
    while Instant::now() < end {
        sleep(whole / 3).await;
        let before = Instant::now();
        let renewed = core.run(RENEW, &[id.into(), token.into(), lease.into()]).await;
        match renewed.and_then(|answer| answer.count()) {
            Ok(1) => end = before + whole,
            Ok(_) => return,
            // Busy: unknown, not lost. Tried again while the lease lasts.
            Err(_) => {}
        }
    }
}

/// Runs a claimed delivery to its end. A lost lease drops the work, which
/// cancels it.
pub(crate) async fn one(core: Arc<Core>, listener: Listener, row: Row, token: String) {
    let job = match claimed(&row) {
        Ok(job) => job,
        Err(error) => return core.warn(&format!("events: a claimed delivery cannot be read ({})", error.code())),
    };
    let limit = Duration::from_secs((listener.deadline + MARGIN) as u64);
    let result = tokio::select! {
        result = timeout(limit, work(&core, call(&listener, &job))) => result,
        () = keep(&core, &job.id, &token) => {
            return core.warn(&format!("events: {} {}: the lease was lost, the try is stopped", job.listener, job.id));
        }
    };
    let result = result.unwrap_or_else(|_| Err(Error::failed("timeout", "the deadline passed")));
    let tried = Tried {
        attempt: job.attempt,
        tries: job.tries,
        left: job.left,
        retry_base: core.settings.retry_base,
        retry_max: core.settings.retry_max,
    };
    let end = judge(result, tried);
    if let End::Dead { class, .. } = &end {
        core.warn(&format!("events: {} of {} {} is dead: {class}", job.listener, job.name, job.id));
    }
    let keyed = (!job.key.is_empty()).then_some( (job.listener.as_str(), job.tenant.as_str(), job.key.as_str()));
    // A busy database is asked again while the lease lasts.
    let until = Instant::now() + Duration::from_secs(core.settings.lease.max(1) as u64);
    let mut wait = Duration::from_millis(50);
    loop {
        match finish(&core, &job.id, &token, &end, keyed).await {
            Ok(true) => return,
            Ok(false) => return core.warn(&format!("events: {} {}: the lease was lost, it may run again", job.listener, job.id)),
            Err(error) if Instant::now() + wait >= until => {
                return core.warn(&format!(
                    "events: {} {}: its end was not stored ({}), it runs again after the lease",
                    job.listener,
                    job.id,
                    error.code()
                ));
            }
            Err(_) => {}
        }
        sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(5));
    }
}
