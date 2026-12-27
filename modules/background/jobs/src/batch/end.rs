//! The end of a member and of a batch.
//!
//! A job ends only its own member row. Whether that was the last one is asked
//! after the commit: two last jobs that end together do not see each other
//! before. A crash between the two is found by the sweep of `tick`.

use serde_json::{Value, json};
use v2_sdk::Error;

use crate::add::{NewJob, add};
use crate::core::Core;
use crate::follow::{CANCELLED, Ended};
use crate::ids;
use crate::state::{CANCELLING, ENDED, MEMBER_DEAD, MEMBER_DONE, MEMBER_DROPPED, MEMBER_OPEN, OPEN};
use crate::store::batches::{
    BATCH, BATCH_CLOSE, BATCH_GET, BATCH_OLD, BATCH_REMOVE, BATCH_STALE, BATCH_TOTALS, ITEM, MEMBER_COUNT,
    MEMBER_END, MEMBER_FAILED, MEMBER_OF, PARAM, THEN, THEN_PRIORITY, THEN_TRIES, TOTAL,
};
use crate::store::tables::{ERROR, ID, LIMITED, PERMS, STATE, TENANT, USER};

/// The most failed jobs that `then` is told of.
const MOST_FAILED: i64 = 100;
/// The batches of each state that one sweep looks at.
const SWEPT: i64 = 100;
const OLD_AT_ONCE: i64 = 50;

/// The batch of a job and the state of the member.
async fn member(core: &Core, transaction: Option<i64>, id: &str) -> Result<Option<(String, i64)>, Error> {
    let rows = core.run_in(transaction, MEMBER_OF, &[id.into()]).await?.rows()?;
    rows.first().map(|row| Ok((row.get(BATCH)?, row.get(STATE)?))).transpose()
}

async fn state(core: &Core, transaction: Option<i64>, batch: &str) -> Result<Option<i64>, Error> {
    let rows = core.run_in(transaction, BATCH_GET, &[batch.into()]).await?.rows()?;
    rows.first().map(|row| row.get(STATE)).transpose()
}

/// Whether the job waits in a batch that was cancelled, so it must not run.
pub(crate) async fn cancelled(core: &Core, transaction: Option<i64>, id: &str) -> Result<bool, Error> {
    match member(core, transaction, id).await? {
        Some((batch, found)) if found == i64::from(MEMBER_OPEN) => {
            Ok(state(core, transaction, &batch).await? == Some(i64::from(CANCELLING)))
        }
        _ => Ok(false),
    }
}

pub(crate) async fn end_member(
    core: &Core,
    transaction: i64,
    id: &str,
    outcome: i32,
    error: Option<&str>,
) -> Result<(), Error> {
    let values = [id.into(), i64::from(outcome).into(), error.into()];
    core.run_in(Some(transaction), MEMBER_END, &values).await?.count()?;
    Ok(())
}

/// Ends the member of the job. None: the job belongs to no batch.
pub(crate) async fn member_ended(
    core: &Core,
    transaction: i64,
    id: &str,
    ended: &Ended<'_>,
) -> Result<Option<String>, Error> {
    let Some((batch, _)) = member(core, Some(transaction), id).await? else { return Ok(None) };
    let (outcome, error) = match ended {
        Ended::Done(_) => (MEMBER_DONE, None),
        Ended::Dead { class, .. } if *class == CANCELLED => (MEMBER_DROPPED, None),
        Ended::Dead { class, .. } => (MEMBER_DEAD, Some(*class)),
    };
    end_member(core, transaction, id, outcome, error).await?;
    Ok(Some(batch))
}

async fn has_open(core: &Core, transaction: Option<i64>, batch: &str) -> Result<bool, Error> {
    let values = [batch.into(), i64::from(MEMBER_OPEN).into(), (-1_i64).into(), 1_i64.into()];
    Ok(!core.run_in(transaction, crate::store::batches::MEMBERS_OPEN, &values).await?.rows()?.is_empty())
}

pub(crate) async fn count(core: &Core, transaction: Option<i64>, batch: &str, outcome: i32) -> Result<i64, Error> {
    core.run_in(transaction, MEMBER_COUNT, &[batch.into(), i64::from(outcome).into()]).await?.count()
}

/// The input of the `then` job: the numbers under the name of its parameter.
async fn numbers(core: &Core, transaction: i64, batch: &str, row: &v2_db_use::Row) -> Result<(Vec<u8>, [i64; 3]), Error> {
    let done = count(core, Some(transaction), batch, MEMBER_DONE).await?;
    let dead = count(core, Some(transaction), batch, MEMBER_DEAD).await?;
    let dropped = count(core, Some(transaction), batch, MEMBER_DROPPED).await?;
    let values = [batch.into(), i64::from(MEMBER_DEAD).into(), MOST_FAILED.into()];
    let rows = core.run_in(Some(transaction), MEMBER_FAILED, &values).await?.rows()?;
    let mut failed = Vec::with_capacity(rows.len());
    for failure in &rows {
        let error: Option<String> = failure.get(ERROR)?;
        failed.push(json!({
            "job": failure.get::<String>(ID)?,
            "item": failure.get::<i64>(ITEM)?,
            "error": error.unwrap_or_default(),
        }));
    }
    let numbers = json!({
        "batch": batch,
        "total": row.get::<i64>(TOTAL)?,
        "done": done,
        "dead": dead,
        "dropped": dropped,
        "cancelled": row.get::<bool>(crate::store::batches::CANCELLED)?,
        "failed": failed,
    });
    let parameter: String = row.get(PARAM)?;
    let input = Value::Object([(parameter, numbers)].into_iter().collect());
    Ok((input.to_string().into_bytes(), [done, dead, dropped]))
}

/// Ends the batch when no job of it is open, and adds `then`. The change of the
/// state is the one thing that only one caller can do, so `then` is added once.
pub(crate) async fn close_in(core: &Core, transaction: i64, batch: &str) -> Result<(), Error> {
    let rows = core.run_in(Some(transaction), BATCH_GET, &[batch.into()]).await?.rows()?;
    let Some(row) = rows.first() else { return Ok(()) };
    let found: i64 = row.get(STATE)?;
    if found == i64::from(ENDED) || has_open(core, Some(transaction), batch).await? {
        return Ok(());
    }
    let values = [batch.into(), found.into(), batch.into()];
    if core.run_in(Some(transaction), BATCH_CLOSE, &values).await?.count()? == 0 {
        return Ok(());
    }
    let (input, [done, dead, dropped]) = numbers(core, transaction, batch, row).await?;
    // Stored, so a job that is run again by hand changes nothing any more.
    let values = [batch.into(), done.into(), dead.into(), dropped.into()];
    core.run_in(Some(transaction), BATCH_TOTALS, &values).await?.count()?;
    let name: String = row.get(THEN)?;
    if name.is_empty() {
        return Ok(());
    }
    let permissions: String = row.get(PERMS)?;
    let then = NewJob {
        name,
        tenant: row.get(TENANT)?,
        user: row.get(USER)?,
        permissions: permissions.split_whitespace().map(str::to_owned).collect(),
        limited: row.get(LIMITED)?,
        input,
        after: 0.0,
        key: None,
        tries: row.get(THEN_TRIES)?,
        priority: row.get(THEN_PRIORITY)?,
        scheduled: false,
        binary: false,
        id: Some(ids::uuid()?),
        internal: true,
    };
    add(core, Some(transaction), then).await?;
    Ok(())
}

async fn close(core: &Core, batch: &str) -> Result<(), Error> {
    // Most ends are not the last one: that costs one read and no transaction.
    if state(core, None, batch).await? == Some(i64::from(ENDED)) || has_open(core, None, batch).await? {
        return Ok(());
    }
    let transaction = core.begin().await?;
    close_in(core, transaction.id(), batch).await?;
    transaction.commit().await?;
    core.wake.notify_one();
    Ok(())
}

/// After a commit that ended a member. A fault is left to the sweep.
pub(crate) async fn try_close(core: &Core, batch: &str) {
    if let Err(error) = close(core, batch).await {
        let message = format!("jobs: batch {batch} could not be ended now ({}), it is tried again", error.code());
        core.warn_rarely("batch", &message);
    }
}

/// Ends the batches that a crash left open, and removes the old ones.
pub(crate) async fn sweep(core: &Core) -> Result<(), Error> {
    for found in [OPEN, CANCELLING] {
        let rows = core.run(BATCH_STALE, &[i64::from(found).into(), SWEPT.into()]).await?.rows()?;
        for row in rows {
            // One that fails does not hold up the others.
            try_close(core, &row.get::<String>(ID)?).await;
        }
    }
    Ok(())
}

pub(crate) async fn clean(core: &Core) -> Result<(), Error> {
    let values = [(-core.settings.keep).into(), OLD_AT_ONCE.into()];
    for row in core.run(BATCH_OLD, &values).await?.rows()? {
        core.run(BATCH_REMOVE, &[row.get::<String>(ID)?.into()]).await?.count()?;
    }
    Ok(())
}
