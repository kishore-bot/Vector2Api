//! One try of one job: run it, renew its lease meanwhile, and store how it ended.

use std::time::Duration;

use tokio::time::{Instant, sleep, sleep_until, timeout, timeout_at};
use v2_sdk::Error;

use crate::ids;
use crate::registry::Job;
use crate::run::judge::{Judged, NotTaken, Rules, judge};
use crate::run::port::{Claimed, End, Port, WorkCall};

/// How long the engine gets to end a try at its deadline before the runner does.
const MARGIN: i64 = 5;

/// Renews the lease at a third of its time. Returns when it is lost. `end` is
/// counted on this machine from before the claim was asked, so it is never later
/// than the one of the database.
async fn keep<P: Port>(port: &P, id: &str, token: &str, lease: i64, mut end: Instant) {
    let lease_time = Duration::from_secs(lease.max(1) as u64);
    let mut next = Instant::now() + lease_time / 3;
    loop {
        sleep_until(next.min(end)).await;
        if Instant::now() >= end {
            return;
        }
        let before = Instant::now();
        match timeout_at(end, port.renew(id, token, lease)).await {
            Ok(Ok(true)) => {
                end = before + lease_time;
                next = before + lease_time / 3;
            }
            Ok(Ok(false)) | Err(_) => return,
            // Busy: unknown, not lost. Try again while the lease lasts.
            Ok(Err(_)) => next = Instant::now() + lease_time / 12,
        }
    }
}

/// Runs a claimed job to its end. A lost lease drops the work, which cancels it.
/// True: the engine took no work.
pub(crate) async fn one<P: Port>(
    port: P,
    job: Job,
    claimed: Claimed,
    token: String,
    rules: Rules,
    asked: Instant,
) -> bool {
    let lease = Duration::from_secs(rules.lease.max(1) as u64);
    if ids::marked(&claimed.id) {
        let kept = match port.gate(&claimed).await {
            Ok(kept) => kept,
            // Nothing ran, so the job comes back without a try.
            Err(_) => Some(End::Again { after: 1, back: true, unran: true, error: None }),
        };
        if let Some(end) = kept {
            store(&port, &claimed, &token, &end, None, lease).await;
            return false;
        }
    }
    let call = WorkCall {
        number: job.number,
        tenant: some(&claimed.tenant),
        user: some(&claimed.user),
        permissions: claimed.permissions.clone(),
        limited: claimed.limited,
        input: claimed.input.clone(),
        seconds: job.deadline,
        id: claimed.id.clone(),
    };
    let limit = Duration::from_secs((job.deadline + MARGIN) as u64);
    let result = {
        let work = timeout(limit, port.work(call));
        let lost = keep(&port, &claimed.id, &token, rules.lease, asked + lease);
        tokio::select! {
            result = work => result,
            () = lost => {
                port.warn(&format!("job {} {}: the lease was lost, so the try is stopped", claimed.name, claimed.id));
                return false;
            }
        }
    };
    let result = result.unwrap_or_else(|_| Err(Error::failed("timeout", "the deadline passed")));
    // Only a step of a saga needs what it returned.
    let answer = match &result {
        Ok((200..=299, body)) if ids::marked(&claimed.id) => Some(body.clone()),
        _ => None,
    };
    let Judged { end, held } = judge(result, &claimed, rules);
    match held {
        Some(NotTaken::Full) => {
            port.warn_rarely("full", "jobs: the engine takes no work now ([limits] max_work), so the jobs wait");
        }
        Some(NotTaken::Roles) => {
            let text = "jobs: the roles or the rights of a user cannot be read now, so the jobs wait. Check their database";
            port.warn_rarely("roles", text);
        }
        None => {}
    }
    if let End::Dead { class, .. } = &end {
        let tries = claimed.tries - claimed.left;
        port.warn(&format!("job {} {} is dead after {tries} tries: {class}", claimed.name, claimed.id));
    }
    store(&port, &claimed, &token, &end, answer.as_deref(), lease).await;
    held.is_some()
}

/// Writes how the try ended. A busy database is asked again while the lease
/// lasts; after that the lease ends and the job runs once more.
async fn store<P: Port>(port: &P, job: &Claimed, token: &str, end: &End, answer: Option<&[u8]>, lease: Duration) {
    let until = Instant::now() + lease;
    let mut wait = Duration::from_millis(50);
    loop {
        match port.end(&job.id, token, end, answer).await {
            Ok(true) => return,
            Ok(false) => {
                port.warn(&format!("job {} {}: the lease was lost, it may run again", job.name, job.id));
                return;
            }
            Err(error) if Instant::now() + wait >= until => {
                port.warn(&format!(
                    "job {} {}: its end was not stored ({}), it runs again after the lease",
                    job.name,
                    job.id,
                    error.code()
                ));
                return;
            }
            Err(_) => {}
        }
        sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(5));
    }
}

fn some(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}
