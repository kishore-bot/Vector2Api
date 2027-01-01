//! Gives new events their place and makes their deliveries, in one transaction
//! that holds the counter row. So places become visible in their order, and no
//! two processes place the same event.

use v2_db_use::{Param, Row, Transaction};
use v2_sdk::Error;

use crate::core::Core;
use crate::ids;
use crate::registry::Registry;
use crate::state::{HELD, READY};
use crate::store::*;

pub(crate) const COUNTER_ROW: &str = "events";
/// The most events of one transaction.
const BLOCK: i64 = 100;

/// Locks the counter row and gives the last place.
pub(crate) async fn lock(transaction: &Transaction<'_>) -> Result<i64, Error> {
    let (row, _) = transaction.run(LOCK, None, &[COUNTER_ROW.into()]).await?.put()?;
    row.get(LAST)
}

/// The fair turn of a new delivery: one more than the last of its tenant, and
/// never before the head of the queue. So one tenant does not stop the others.
async fn turn(transaction: &Transaction<'_>, listener: &str, tenant: &str) -> Result<i64, Error> {
    let first = async |fun, args: &[Param]| {
        let rows = transaction.run(fun, None, args).await?.rows()?;
        rows.first().map(|row| row.get::<i64>(TURN)).transpose()
    };
    let head = first(HEAD_TURN, &[listener.into()]).await?.unwrap_or(0);
    let last = first(LAST_TURN, &[listener.into(), tenant.into()]).await?;
    Ok(last.map_or(head, |last| head.max(last.saturating_add(1))))
}

async fn deliver(
    transaction: &Transaction<'_>,
    event: &Row,
    place: i64,
    listener: &str,
    tries: i64,
) -> Result<(), Error> {
    let tenant: String = event.get(TENANT)?;
    let key: String = event.get(KEY)?;
    let mut state = READY;
    if !key.is_empty() {
        let args = [listener.into(), tenant.as_str().into(), key.as_str().into()];
        if !transaction.run(BUSY_KEY, None, &args).await?.rows()?.is_empty() {
            state = HELD;
        }
    }
    let values: [Param; 12] = [
        ids::uuid()?.into(),
        event.get::<String>(ID)?.into(),
        listener.into(),
        event.get::<String>(NAME)?.into(),
        tenant.as_str().into(),
        key.into(),
        event.get::<String>(DATA)?.into(),
        event.get::<i64>(DEPTH)?.into(),
        place.into(),
        state.into(),
        turn(transaction, listener, &tenant).await?.into(),
        tries.into(),
    ];
    transaction.run(ADD_DELIVERY, None, &values).await?;
    Ok(())
}

/// Places one block of new events. Gives how many.
pub(crate) async fn place(core: &Core, registry: &Registry) -> Result<usize, Error> {
    // A cheap look first, so an idle process takes no lock.
    if core.run(NEW, &[1.into(), core.service()]).await?.rows()?.is_empty() {
        return Ok(0);
    }
    // Before the connection: a process waits for the row with one at most.
    let _row = core.ends.row.lock().await;
    let transaction = core.begin().await?;
    let mut last = lock(&transaction).await?;
    let events = transaction.run(NEW, None, &[BLOCK.into(), core.service()]).await?.rows()?;
    for event in &events {
        last += 1;
        // Without a service, an event of a service stays one: the app was split before.
        let owner = core.settings.service.clone().or(event.get(SERVICE)?);
        transaction.run(SET_PLACE, None, &[event.get::<String>(ID)?.into(), last.into(), owner.into()]).await?;
        let name: String = event.get(NAME)?;
        for listener in registry.of_event(&name) {
            deliver(&transaction, event, last, &listener.name, listener.retries + 1).await?;
        }
        // Brokers take every event, with the most tries a listener may have.
        for broker in &core.settings.forward {
            deliver(&transaction, event, last, broker, 21).await?;
        }
    }
    transaction.run(SET_LAST, None, &[COUNTER_ROW.into(), last.into()]).await?;
    transaction.commit().await?;
    Ok(events.len())
}
