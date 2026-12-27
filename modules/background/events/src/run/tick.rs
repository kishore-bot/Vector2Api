//! The regular work: retries that are due, leases that ended, the removal of old
//! events. Every step is safe on many workers and machines at once.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::{Instant, sleep};
use v2_db_use::{Fun, Time};
use v2_sdk::Error;

use crate::core::Core;
use crate::run::end::{End, finish};
use crate::store::*;

const BLOCK: i64 = 500;
/// The most blocks in one go, so that one step cannot hold up the others.
const BLOCKS: usize = 20;
const EVERY: Duration = Duration::from_millis(500);
const CLEAN_EVERY: Duration = Duration::from_secs(60);
const CRASHED: &str = "ListenerCrashed";
const CRASHED_TEXT: &str = "the lease ended: the worker stopped or was cut off";

async fn blocks(core: &Core, fun: Fun, args: &[v2_db_use::Param]) -> Result<i64, Error> {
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

/// Due retries become ready, and deliveries of a lost worker are tried again.
pub(crate) async fn move_on(core: &Core) -> Result<(), Error> {
    if blocks(core, DUE, &[BLOCK.into()]).await? > 0 {
        core.ready.notify_one();
    }
    for row in core.run(EXPIRED, &[BLOCK.into()]).await?.rows()? {
        let id: String = row.get(ID)?;
        let token: Option<String> = row.get(TOKEN)?;
        let (listener, tenant, key): (String, String, String) = (row.get(LISTENER)?, row.get(TENANT)?, row.get(KEY)?);
        let (class, text) = (CRASHED.to_owned(), CRASHED_TEXT.to_owned());
        let end = if row.get::<i64>(LEFT)? > 0 {
            End::Again { after: core.settings.retry_base, back: false, unran: false, class, text }
        } else {
            End::Dead { class, text }
        };
        let keyed = (!key.is_empty()).then_some((listener.as_str(), tenant.as_str(), key.as_str()));
        finish(core, &id, token.as_deref().unwrap_or_default(), &end, keyed).await?;
        core.warn(&format!("events: {listener} {id}: {CRASHED_TEXT}"));
    }
    Ok(())
}

/// The moment `seconds` ago.
fn before(seconds: i64) -> Time {
    Time(Time::now().0.saturating_sub(seconds.saturating_mul(1_000_000)))
}

async fn clean(core: &Core) -> Result<(), Error> {
    blocks(core, CLEAN_EVENTS, &[before(core.settings.keep).into(), BLOCK.into()]).await?;
    let dead = blocks(core, CLEAN_DEAD, &[before(core.settings.keep_dead).into(), BLOCK.into()]).await?;
    if dead > 0 {
        core.warn(&format!("events: removed {dead} dead deliveries older than [events] keep_dead"));
    }
    Ok(())
}

/// Runs until `stop` ends. A round that began is finished.
pub(crate) async fn tick(core: Arc<Core>, stop: impl Future<Output = ()>) {
    tokio::pin!(stop);
    let said = |step: &'static str, result: Result<(), Error>| {
        if let Err(error) = result {
            core.warn_rarely(step, &format!("events: {step} failed ({}), it is tried again", error.code()));
        }
    };
    let mut cleaned: Option<Instant> = None;
    loop {
        said("moving due deliveries", move_on(&core).await);
        if cleaned.is_none_or(|at| at.elapsed() >= CLEAN_EVERY) {
            cleaned = Some(Instant::now());
            said("removing old events", clean(&core).await);
        }
        tokio::select! {
            () = &mut stop => return,
            () = sleep(EVERY) => {}
        }
    }
}
