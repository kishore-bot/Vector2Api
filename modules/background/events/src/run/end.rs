//! Claiming a delivery and storing how a try ended. A keyed one frees its key
//! when it is done or dead: then the next one of that key may run.

use v2_db_use::{Param, Row, Transaction};
use v2_sdk::Error;

use crate::core::Core;
use crate::sequence::lock;
use crate::store::*;

pub(crate) enum End {
    Done,
    Dead { class: String, text: String },
    /// Again after a pause. `back`: the try is given back. `unran`: nothing ran.
    Again { after: i64, back: bool, unran: bool, class: String, text: String },
}

/// Takes the delivery `id`. None: another worker was first.
pub(crate) async fn claim(core: &Core, id: &str, token: &str) -> Result<Option<Row>, Error> {
    match core.run(CLAIM, &[id.into(), token.into(), core.settings.lease.into()]).await {
        Ok(answer) => answer.row().map(Some),
        Err(error) if error.code() == GONE => Ok(None),
        Err(error) => Err(error),
    }
}

fn step(id: &str, token: &str, end: &End) -> (v2_db_use::Fun, Vec<Param>) {
    let mine: Vec<Param> = vec![id.into(), token.into()];
    let more: Vec<Param> = match end {
        End::Done => return (DONE, mine),
        End::Dead { class, text } => vec![class.as_str().into(), text.as_str().into()],
        End::Again { after, back, unran, class, text } => vec![
            (*after).into(),
            i64::from(*back).into(),
            i64::from(*unran).into(),
            class.as_str().into(),
            text.as_str().into(),
        ],
    };
    let fun = if matches!(end, End::Dead { .. }) { DIE } else { AGAIN };
    (fun, mine.into_iter().chain(more).collect())
}

/// The next one of the key may run.
pub(crate) async fn release(
    transaction: &Transaction<'_>,
    listener: &str,
    tenant: &str,
    key: &str,
) -> Result<(), Error> {
    let args = [listener.into(), tenant.into(), key.into()];
    let next = transaction.run(NEXT_HELD, None, &args).await?.rows()?;
    if let Some(row) = next.first() {
        transaction.run(PROMOTE, None, &[row.get::<String>(ID)?.into()]).await?;
    }
    Ok(())
}

/// Ends a try, only with its token. False: the lease is lost. `keyed` is the
/// listener, tenant and key of a delivery with a key.
pub(crate) async fn finish(
    core: &Core,
    id: &str,
    token: &str,
    end: &End,
    keyed: Option<(&str, &str, &str)>,
) -> Result<bool, Error> {
    let (fun, args) = step(id, token, end);
    let frees = matches!(end, End::Done | End::Dead { .. });
    let Some((listener, tenant, key)) = keyed.filter(|_| frees) else {
        return Ok(core.run(fun, &args).await?.count()? == 1);
    };
    // Under the lock of the counter, so no delivery of the key is added between.
    let transaction = core.begin().await?;
    lock(&transaction).await?;
    let ended = transaction.run(fun, None, &args).await?.count()? == 1;
    if ended {
        release(&transaction, listener, tenant, key).await?;
    }
    transaction.commit().await?;
    core.ready.notify_one();
    Ok(ended)
}

