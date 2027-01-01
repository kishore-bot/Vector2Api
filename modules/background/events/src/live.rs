//! What live readers need.
//!
//! - `events.tail/1` `[after INT or NULL]` gives, as they get their place, all
//!   events of all types and tenants: each a text `[place, id, type, tenant, data]`.
//!   With NULL the first item is `[place]`, where the tail starts.
//!   One tail feeds the channels of a process. NULL starts at the newest.
//! - `events.read/1` `[type, shared BOOL, asker or NULL, after TEXT]` -> `[LIST
//!   of [id, place, data], more BOOL, place of `after`]`: the events after the one
//!   with this id, of the tenant of the asker. An id that is gone is refused:
//!   events are missing.

use std::sync::Arc;
use std::time::Duration;

use v2_sdk::{Args, AsyncHost, Call, Error, Out, Reply, Val, Work};

use crate::core::Core;
use crate::sequence::COUNTER_ROW;
use crate::store::*;

/// The most events of one read. A reader that is further behind reads again.
const PAGE: i64 = 1000;
const BLOCK: i64 = 200;
const SHORTEST: Duration = Duration::from_millis(20);

async fn newest(core: &Core) -> Result<i64, Error> {
    let rows = core.run(MARK, &[COUNTER_ROW.into()]).await?.rows()?;
    rows.first().map_or(Ok(0), |row| row.get(LAST))
}

async fn follow(core: Arc<Core>, mut after: Option<i64>, mut out: Out, host: AsyncHost) -> Result<(), Error> {
    core.store.load().await?;
    let longest = Duration::from_millis(core.settings.poll_ms);
    let stop = host.stopping();
    tokio::pin!(stop);
    let mut wait = SHORTEST;
    if after.is_none() {
        // The first item says where the tail starts, so that a tail that is
        // opened again goes on there and skips nothing.
        let start = newest(&core).await?;
        out.send(serde_json::json!([start]).to_string()).await?;
        after = Some(start);
    }
    loop {
        let mut last = after.unwrap_or_default();
        // Made before the look, so a place given meanwhile is not slept over.
        let woken = core.placed.notified();
        let rows = core.run(AFTER, &[last.into(), BLOCK.into(), core.service()]).await?.rows()?;
        for row in &rows {
            let place: i64 = row.get(PLACE)?;
            let (name, tenant, data): (String, String, String) = (row.get(NAME)?, row.get(TENANT)?, row.get(DATA)?);
            let item = serde_json::json!([place, row.get::<String>(ID)?, name, tenant, data]);
            out.send(item.to_string()).await?;
            last = place;
        }
        after = Some(last);
        if !rows.is_empty() {
            wait = SHORTEST;
            continue;
        }
        tokio::select! {
            biased;
            () = &mut stop => return Ok(()),
            () = woken => wait = SHORTEST,
            () = tokio::time::sleep(wait) => wait = (wait * 2).min(longest),
        }
    }
}

pub(crate) fn tail(call: Call<Arc<Core>>, out: Out) -> Work {
    let core = call.instance().clone();
    let after = call.args().and_then(|args| if args.is_null(0) { Ok(None) } else { args.int(0).map(Some) });
    let host = call.host().clone();
    Box::pin(async move {
        follow(core, after?, out, host).await?;
        Ok(Reply::Nothing)
    })
}

struct Asked {
    name: String,
    tenant: String,
    after: String,
}

fn asked(args: &Args<'_>) -> Result<Asked, Error> {
    let name = args.text(0)?.to_owned();
    let shared = args.bool(1)?;
    let tenant = if shared || args.is_null(2) { "" } else { args.list(2)?.text(1)? };
    if !shared && tenant.is_empty() {
        return Err(Error::refused("E_FORBIDDEN", format!("Flow[{name}] needs a tenant, and there is none here")));
    }
    Ok(Asked { name, tenant: tenant.to_owned(), after: args.text(3)?.to_owned() })
}

/// Whether the text has the form of an event id, so the database gets no other.
fn is_id(text: &str) -> bool {
    text.len() == 36 && text.bytes().enumerate().all(|(at, byte)| match at {
        8 | 13 | 18 | 23 => byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

async fn backlog(core: &Core, asked: Asked) -> Result<Val, Error> {
    core.store.load().await?;
    let missing = || {
        Error::refused(
            "E_CONFLICT",
            "events are missing: the event to go on after is no longer kept ([events] keep) or never was one of \
             yours. Read the data again, then follow from now.",
        )
    };
    if !is_id(&asked.after) {
        return Err(missing());
    }
    let (name, tenant) = (asked.name.as_str(), asked.tenant.as_str());
    let args = [asked.after.as_str().into(), name.into(), tenant.into(), core.service()];
    let found = core.run(PLACE_OF, &args).await?.rows()?;
    let place: i64 = found.first().ok_or_else(missing)?.get(PLACE)?;
    let args = [name.into(), tenant.into(), place.into(), PAGE.into(), core.service()];
    let rows = core.run(BACKLOG, &args).await?.rows()?;
    let more = rows.len() as i64 == PAGE;
    let items = rows.iter().map(|row| {
        Ok(Val::list([Val::Text(row.get(ID)?), Val::Int(row.get(PLACE)?), Val::Text(row.get(DATA)?)]))
    });
    Ok(Val::list([Val::List(items.collect::<Result<_, Error>>()?), Val::Bool(more), Val::Int(place)]))
}

pub(crate) fn read(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| asked(&args));
    Box::pin(async move { Ok(Reply::Value(backlog(&core, asked?).await?)) })
}

#[cfg(test)]
mod tests {
    use super::is_id;

    #[test]
    fn only_the_form_of_an_id_goes_to_the_database() {
        assert!(is_id("018f0000-0000-7000-8000-000000000000"));
        assert!(!is_id("1"));
        assert!(!is_id("018f0000-0000-7000-8000-00000000000g"));
    }
}
