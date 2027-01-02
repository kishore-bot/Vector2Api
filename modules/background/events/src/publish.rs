//! Storing an event.
//!
//! - `events.add/1` `[type, data BYTES, key or NULL, asker or NULL, transaction or
//!   NULL, shared BOOL, work TEXT or NULL]` -> the event id. What `Send` of Python
//!   calls. The tenant is the one of the asker cell of the engine,
//!   `[handle, tenant, user, permissions, limited]`.
//! - `events.publish/1` `[type, data BYTES, key or NULL, tenant or NULL,
//!   transaction or NULL]` -> the event id. For other modules; private.
//! - `events.open/1` `[]` -> the database entry, with the tables loaded.

use std::sync::Arc;

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::core::Core;
use crate::ids;
use crate::store::{ADD_EVENT, PENDING_OF, UNPLACED_OF, WAITING_FOR};

/// The most bytes of one event, as the engine limits it too.
const MOST_DATA: usize = 64 * 1024;
/// The tenant and the key are indexed; MySQL holds 255 of them.
const MOST_TEXT: usize = 255;
/// How many listeners may lead one to the next.
const MOST_DEPTH: i64 = 16;

struct New {
    name: String,
    data: Vec<u8>,
    key: String,
    tenant: String,
    transaction: Option<i64>,
    depth: i64,
}

fn refused(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

/// NULL or a text.
fn optional<'a>(args: &Args<'a>, index: usize) -> Result<Option<&'a str>, Error> {
    if args.is_null(index) { Ok(None) } else { args.text(index).map(Some) }
}

/// The work id of a listener is `event:depth`, so what it sends is one deeper.
pub(crate) fn depth_after(work: Option<&str>) -> i64 {
    work.and_then(|work| work.split_once(':')).and_then(|(_, depth)| depth.parse::<i64>().ok()).map_or(0, |d| d + 1)
}

async fn store(core: &Core, event: New) -> Result<String, Error> {
    if event.data.len() > MOST_DATA {
        return Err(Error::refused("E_TOO_LARGE", format!("{}: an event has at most {MOST_DATA} bytes", event.name)));
    }
    if event.tenant.len() > MOST_TEXT || event.key.len() > MOST_TEXT || event.name.len() > MOST_TEXT {
        return Err(refused("the type, tenant and key of an event are at most 255 bytes"));
    }
    if event.depth > MOST_DEPTH {
        return Err(refused(format!(
            "{}: {MOST_DEPTH} listeners sent events one after the other. Listeners send to each other in a \
             circle; break it.",
            event.name
        )));
    }
    let data = String::from_utf8(event.data).ok().filter(|text| !text.contains('\0'));
    let data = data.ok_or_else(|| refused("the data of an event is JSON text"))?;
    let transaction = event.transaction;
    let tenant = || event.tenant.as_str().into();
    // Counted before the add, so adds at the same moment may pass it by a few.
    let unplaced = core.run_in(transaction, UNPLACED_OF, &[tenant(), core.service()]).await?.count()?;
    let mut pending = core.run_in(transaction, PENDING_OF, &[tenant()]).await?.count()?;
    // The second count only when the first one could refuse, so it costs nothing
    // while all is well.
    let least = core.settings.max_waiting.min(core.settings.max_forward);
    // What waits for a receiver that the app no longer has does not count. Looked
    // at only near the limit; before the app runs, all of it counts.
    if unplaced + pending >= least
        && let Ok(registry) = core.registry().await
    {
        let args = [event.tenant.as_str().into(), registry.receivers(&core.settings.forward).into()];
        pending = core.run_in(transaction, WAITING_FOR, &args).await?.count()?;
    }
    let forward = if core.settings.forward.is_empty() || unplaced + pending < least {
        0
    } else {
        let args = [event.tenant.as_str().into(), core.settings.forward.clone().into()];
        core.run_in(transaction, WAITING_FOR, &args).await?.count()?
    };
    if forward >= core.settings.max_forward {
        return Err(Error::refused(
            "E_UNAVAILABLE",
            format!(
                "this tenant has {forward} events that wait for a broker, the most allowed. Check that the broker of \
                 [events] forward runs, or raise [events] max_forward"
            ),
        ));
    }
    // The two counts are not of one moment, so the difference may be a little below 0.
    let waiting = unplaced + (pending - forward).max(0);
    if waiting >= core.settings.max_waiting {
        return Err(Error::refused(
            "E_UNAVAILABLE",
            format!("this tenant has {waiting} waiting events, the most allowed. Wait, or raise [events] max_waiting"),
        ));
    }
    let id = ids::uuid()?;
    let values = [
        id.as_str().into(),
        event.name.into(),
        event.tenant.into(),
        event.key.into(),
        data.into(),
        event.depth.into(),
        core.service(),
    ];
    core.run_in(transaction, ADD_EVENT, &values).await?;
    core.stored.notify_one();
    Ok(id)
}

fn read_add(args: &Args<'_>) -> Result<New, Error> {
    let name = args.text(0)?.to_owned();
    let shared = args.bool(5)?;
    let tenant = if shared || args.is_null(3) { "" } else { args.list(3)?.text(1)? };
    if !shared && tenant.is_empty() {
        return Err(refused(format!("Send[{name}] needs a tenant, and there is none here")));
    }
    Ok(New {
        data: args.bytes(1)?.to_vec(),
        key: optional(args, 2)?.unwrap_or_default().to_owned(),
        tenant: tenant.to_owned(),
        transaction: if args.is_null(4) { None } else { Some(args.int(4)?) },
        depth: depth_after(optional(args, 6)?),
        name,
    })
}

fn read_publish(args: &Args<'_>) -> Result<New, Error> {
    Ok(New {
        name: args.text(0)?.to_owned(),
        data: args.bytes(1)?.to_vec(),
        key: optional(args, 2)?.unwrap_or_default().to_owned(),
        tenant: optional(args, 3)?.unwrap_or_default().to_owned(),
        transaction: if args.is_null(4) { None } else { Some(args.int(4)?) },
        depth: 0,
    })
}

fn answer(call: Call<Arc<Core>>, read: fn(&Args<'_>) -> Result<New, Error>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| read(&args));
    Box::pin(async move { Ok(Reply::Value(Val::Text(store(&core, asked?).await?))) })
}

pub(crate) fn add(call: Call<Arc<Core>>) -> Work {
    answer(call, read_add)
}

pub(crate) fn publish(call: Call<Arc<Core>>) -> Work {
    answer(call, read_publish)
}

pub(crate) fn open(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    Box::pin(async move {
        core.store.load().await?;
        Ok(Reply::Value(Val::Text(core.settings.database.clone())))
    })
}

#[cfg(test)]
mod tests {
    use super::depth_after;

    #[test]
    fn only_the_work_of_a_listener_goes_deeper() {
        assert_eq!(depth_after(None), 0);
        assert_eq!(depth_after(Some("6f1e-jobid")), 0);
        assert_eq!(depth_after(Some("abc:2")), 3);
    }
}
