//! The services of batches, what `.batch(...)`, `batch_progress` and
//! `cancel_batch` of Python call.
//!
//! - `jobs.batch/1` `[name, LIST of input BYTES, after or NULL, key or NULL,
//!   then or NULL, asker, transaction or NULL]` -> the id of the batch
//! - `jobs.batch_progress/1` `[id, asker]` -> `[total, done, dead, dropped,
//!   state, cancelled]`
//! - `jobs.batch_cancel/1` `[id, asker, transaction or NULL]` -> NOTHING

use std::sync::Arc;

use v2_db_use::Row;
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::batch::create::{NewBatch, create};
use crate::batch::end::{close_in, count, try_close};
use crate::core::Core;
use crate::duration::seconds;
use crate::external::{optional, texts, transaction};
use crate::ids;
use crate::state::{CANCELLING, ENDED, MEMBER_DEAD, MEMBER_DONE, MEMBER_DROPPED, MEMBER_OPEN};
use crate::store::batches::{
    BATCH_CANCEL, BATCH_GET, CANCELLED, DEAD_COUNT, DONE_COUNT, DROPPED_COUNT, ITEM, MEMBERS_OPEN, TOTAL,
};
use crate::store::blocks::{BLOCK, DROP_BLOCK, MARK_BLOCK};
use crate::store::tables::{ID, STATE, TENANT, USER};

/// Who asks: the verified caller, or the app itself outside a request.
pub(crate) struct Asker {
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    pub(crate) limited: bool,
}

/// The cell of the engine, `[handle, tenant, user, permissions, limited]`, or NULL.
pub(crate) fn asker(args: &Args<'_>, index: usize) -> Result<Asker, Error> {
    if args.is_null(index) {
        return Ok(Asker { tenant: String::new(), user: String::new(), permissions: Vec::new(), limited: false });
    }
    let cell = args.list(index)?;
    Ok(Asker {
        tenant: cell.text(1)?.to_owned(),
        user: cell.text(2)?.to_owned(),
        permissions: texts(&cell, 3)?,
        limited: cell.bool(4)?,
    })
}

fn read(args: &Args<'_>) -> Result<(NewBatch, Option<i64>), Error> {
    let cells = args.to_val();
    let refused = |message: &str| Error::refused("E_VALIDATION", message.to_owned());
    let Val::List(cells) = cells else { return Err(refused("jobs.batch/1 takes a list")) };
    let after = cells.get(2).filter(|value| **value != Val::Null).map_or(Some(0.0), seconds);
    let inputs = match cells.get(1) {
        Some(Val::List(inputs)) => inputs
            .iter()
            .map(|input| match input {
                Val::Bytes(input) => Ok(input.clone()),
                _ => Err(refused("the inputs of a batch are BYTES")),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(refused("the inputs of a batch are a list")),
    };
    let who = asker(args, 5)?;
    let batch = NewBatch {
        name: args.text(0)?.to_owned(),
        inputs,
        after: after.ok_or_else(|| refused("set after to a delay such as \"10m\", up to 365 days"))?,
        key: optional(args, 3)?.map(str::to_owned),
        then: optional(args, 4)?.map(str::to_owned),
        tenant: who.tenant,
        user: who.user,
        permissions: who.permissions,
        limited: who.limited,
    };
    Ok((batch, transaction(args, 6)?))
}

async fn stored(core: &Core, outer: Option<i64>, batch: NewBatch) -> Result<String, Error> {
    let id = match outer {
        Some(number) => create(core, number, batch).await?,
        None => {
            let own = core.begin().await?;
            let id = create(core, own.id(), batch).await?;
            own.commit().await?;
            id
        }
    };
    core.wake.notify_one();
    Ok(id)
}

pub(crate) fn batch(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read(&args));
    Box::pin(async move {
        let (batch, transaction) = asked?;
        Ok(Reply::Value(Val::Text(stored(&core, transaction, batch).await?)))
    })
}

/// The row of the batch, for its owner only. Others hear that there is none.
async fn owned(core: &Core, transaction: Option<i64>, id: &str, who: &Asker) -> Result<Row, Error> {
    let none = || Error::refused("E_NOT_FOUND", "there is no batch with this id");
    if !ids::is_uuid(id) {
        return Err(none());
    }
    let rows = core.run_in(transaction, BATCH_GET, &[id.into()]).await?.rows()?;
    let row = rows.into_iter().next().ok_or_else(none)?;
    if row.get::<String>(TENANT)? != who.tenant || row.get::<String>(USER)? != who.user {
        return Err(none());
    }
    Ok(row)
}

async fn progress(core: &Core, id: &str, who: &Asker) -> Result<Val, Error> {
    let row = owned(core, None, id, who).await?;
    let state: i64 = row.get(STATE)?;
    let cancelled: bool = row.get(CANCELLED)?;
    let numbers = if state == i64::from(ENDED) {
        [row.get(DONE_COUNT)?, row.get(DEAD_COUNT)?, row.get(DROPPED_COUNT)?]
    } else {
        [
            count(core, None, id, MEMBER_DONE).await?,
            count(core, None, id, MEMBER_DEAD).await?,
            count(core, None, id, MEMBER_DROPPED).await?,
        ]
    };
    let word = match i32::try_from(state) {
        Ok(ENDED) => "ended",
        Ok(CANCELLING) => "cancelling",
        _ => "running",
    };
    let [done, dead, dropped]: [i64; 3] = numbers;
    Ok(Val::list([
        Val::Int(row.get(TOTAL)?),
        Val::Int(done),
        Val::Int(dead),
        Val::Int(dropped),
        Val::from(word),
        Val::Bool(cancelled),
    ]))
}

pub(crate) fn batch_progress(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((args.text(0)?.to_owned(), asker(&args, 1)?)));
    Box::pin(async move {
        let (id, who) = asked?;
        Ok(Reply::Value(progress(&core, &id, &who).await?))
    })
}

/// Removes the jobs of a block that do not run, and ends their members.
async fn drop_block(core: &Core, transaction: i64, jobs: Vec<String>) -> Result<(), Error> {
    let values = [jobs.into(), BLOCK.into()];
    let marked = core.run_in(Some(transaction), MARK_BLOCK, &values).await?.rows()?;
    let dropped = marked.iter().map(|row| row.get::<String>(ID)).collect::<Result<Vec<_>, _>>()?;
    if !dropped.is_empty() {
        core.run_in(Some(transaction), DROP_BLOCK, &[dropped.into()]).await?.count()?;
    }
    Ok(())
}

/// Drops the jobs that wait. Those that run end by themselves; one that fails
/// then gets no new try.
async fn cancel(core: &Core, transaction: i64, id: &str, who: &Asker) -> Result<(), Error> {
    owned(core, Some(transaction), id, who).await?;
    let values = [id.into(), i64::from(CANCELLING).into()];
    if core.run_in(Some(transaction), BATCH_CANCEL, &values).await?.count()? == 0 {
        // It ended or was cancelled before: nothing to do.
        return Ok(());
    }
    let mut after = -1_i64;
    loop {
        let values = [id.into(), i64::from(MEMBER_OPEN).into(), after.into(), BLOCK.into()];
        let rows = core.run_in(Some(transaction), MEMBERS_OPEN, &values).await?.rows()?;
        let mut jobs = Vec::with_capacity(rows.len());
        for row in &rows {
            after = row.get(ITEM)?;
            jobs.push(row.get::<String>(ID)?);
        }
        if !jobs.is_empty() {
            drop_block(core, transaction, jobs).await?;
        }
        if rows.len() < BLOCK as usize {
            break;
        }
    }
    close_in(core, transaction, id).await
}

pub(crate) fn batch_cancel(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| Ok((args.text(0)?.to_owned(), asker(&args, 1)?, transaction(&args, 2)?)));
    Box::pin(async move {
        let (id, who, outer) = asked?;
        match outer {
            Some(number) => cancel(&core, number, &id, &who).await?,
            None => {
                let own = core.begin().await?;
                cancel(&core, own.id(), &id, &who).await?;
                own.commit().await?;
                try_close(&core, &id).await;
            }
        }
        core.wake.notify_one();
        Ok(Reply::Nothing)
    })
}
