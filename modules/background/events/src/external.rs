//! How brokers take stored events. A broker named in `[events] forward` gets a
//! delivery for every event and takes them as a listener would. Private.
//!
//! - `events.take/1` `[names LIST, many]` -> for each `[id, token, attempt,
//!   tenant or NULL, type, key or NULL, data BYTES, cloudevent TEXT, media type]`.
//!   The lease is `[events] lease`; finish before it ends, or it is given again.
//! - `events.finish/1` `[id, token, "done" | "retry" | "wait" | "dead", class, text]`
//!   -> BOOL. "wait": the broker cannot be reached; no try is used and the pause
//!   grows to `retry_max`.

use std::sync::Arc;

use v2_db_use::{Row, Time};
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::cloud::{STRUCTURED, envelope};
use crate::core::Core;
use crate::ids;
use crate::run::{End, claim, finish as end_try, move_on, pause};
use crate::settings::module_name;
use crate::store::*;

const MOST_TAKEN: i64 = 100;

fn refused(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn asked(args: &Args<'_>) -> Result<(Vec<String>, i64), Error> {
    let list = args.list(0)?;
    let names = (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect::<Result<Vec<_>, _>>()?;
    let many = args.int(1)?;
    if names.is_empty() || !names.iter().all(|name| module_name(name)) || !(1..=MOST_TAKEN).contains(&many) {
        return Err(refused("take 1 to 100 events of at least one name such as kafka/out"));
    }
    Ok((names, many))
}

fn item(core: &Core, row: &Row, token: String) -> Result<Val, Error> {
    let optional = |text: String| if text.is_empty() { Val::Null } else { Val::Text(text) };
    let (name, data, event): (String, String, String) = (row.get(NAME)?, row.get(DATA)?, row.get(EVENT)?);
    let made: Time = row.get(MADE)?;
    let cloud = envelope(&event, &name, &core.settings.source, made, &data);
    Ok(Val::list([
        Val::Text(row.get(ID)?),
        Val::Text(token),
        Val::Int(row.get(ATTEMPT)?),
        optional(row.get(TENANT)?),
        Val::Text(name),
        optional(row.get(KEY)?),
        Val::Bytes(data.into_bytes()),
        Val::Text(cloud),
        Val::from(STRUCTURED),
    ]))
}

async fn taken(core: &Core, names: Vec<String>, many: i64) -> Result<Vec<Val>, Error> {
    core.store.load().await?;
    move_on(core).await?;
    // Also by the plain name: deliveries from before the app was split.
    let names: Vec<String> = match &core.settings.service {
        Some(_) => names.iter().map(|name| core.settings.broker(name)).chain(names.iter().cloned()).collect(),
        None => names,
    };
    let rows = core.run(LOOK, &[names.into(), many.into()]).await?.rows()?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let token = ids::token()?;
        match claim(core, &row.get::<String>(ID)?, &token).await {
            Ok(Some(claimed)) => found.push(item(core, &claimed, token)?),
            Ok(None) => {}
            // What is claimed already must reach the caller, or it waits out its lease.
            Err(error) if !found.is_empty() => {
                core.warn(&format!("events: a delivery could not be taken ({})", error.code()));
                break;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(found)
}

pub(crate) fn take(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| asked(&args));
    Box::pin(async move {
        let (names, many) = asked?;
        Ok(Reply::Value(Val::List(taken(&core, names, many).await?)))
    })
}

struct Finish {
    id: String,
    token: String,
    outcome: String,
    class: String,
    text: String,
}

async fn finished(core: &Core, finish: Finish) -> Result<bool, Error> {
    let cut = |text: &str, most| text.chars().filter(|c| *c != '\0').take(most).collect::<String>();
    let (class, text) = (cut(&finish.class, 128), cut(&finish.text, 300));
    let rows = core.run(ONE, &[finish.id.as_str().into()]).await?.rows()?;
    let Some(row) = rows.first() else { return Ok(false) };
    let (listener, tenant, key): (String, String, String) = (row.get(LISTENER)?, row.get(TENANT)?, row.get(KEY)?);
    let end = match finish.outcome.as_str() {
        "done" => End::Done,
        "dead" => End::Dead { class, text },
        "wait" | "retry" => {
            let rows = core.run(ONE_TRIES, &[finish.id.as_str().into()]).await?.rows()?;
            let Some(row) = rows.first() else { return Ok(false) };
            let tried = (row.get(ATTEMPT)?, row.get(LEFT)?);
            let pauses = (core.settings.retry_base, core.settings.retry_max);
            unsent(finish.outcome == "wait", tried, pauses, class, text)
        }
        _ => return Err(refused("the outcome is done, retry, wait or dead")),
    };
    let keyed = (!key.is_empty()).then_some((listener.as_str(), tenant.as_str(), key.as_str()));
    end_try(core, &finish.id, &finish.token, &end, keyed).await
}

/// What a delivery that was not sent becomes. `wait`: the try is given back, and
/// the attempt still counts, so the pause grows.
fn unsent(wait: bool, (attempt, left): (i64, i64), (base, most): (i64, i64), class: String, text: String) -> End {
    if !wait && left == 0 {
        return End::Dead { class, text };
    }
    let after = pause(base, most, attempt - 1);
    End::Again { after, back: wait, unran: false, class, text }
}

pub(crate) fn finish(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        Ok(Finish {
            id: args.text(0)?.to_owned(),
            token: args.text(1)?.to_owned(),
            outcome: args.text(2)?.to_owned(),
            class: args.text(3)?.to_owned(),
            text: args.text(4)?.to_owned(),
        })
    });
    Box::pin(async move { Ok(Reply::Value(Val::Bool(finished(&core, asked?).await?))) })
}

#[cfg(test)]
mod tests {
    use super::{End, unsent};

    #[test]
    fn a_broker_that_is_down_kills_no_event_and_is_asked_less_often() {
        let after = |wait, attempt| match unsent(wait, (attempt, 0), (1, 300), String::new(), String::new()) {
            End::Again { after, back, .. } => Some((after, back)),
            _ => None,
        };
        assert_eq!(after(false, 21), None);
        let (first, back) = after(true, 1).expect("again");
        let (later, _) = after(true, 40).expect("again");
        assert!(back && first == 1 && later > 200);
    }
}
