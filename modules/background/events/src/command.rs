//! `events.command/1`: `vector2 events ...`. `[entry, folder, words, flavor]` ->
//! `[exit, text]`. No list shows the data of an event.

use std::fmt::Write;
use std::sync::Arc;

use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::core::Core;
use crate::run::release;
use crate::sequence::lock;
use crate::state::{DEAD, HELD, READY, RUNNING, WAITING, word};
use crate::store::*;

const SHOWN: i64 = 100;
const USAGE: &str = "vector2 events list | dead | retry ID | drop ID\nOutside dev, retry and drop need --confirm ID.\n";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Order {
    List,
    Dead,
    Retry(String),
    Drop(String),
}

/// The order of the words. The `Err` is the text for the user.
pub(crate) fn parse(words: &[String], flavor: &str) -> Result<Order, String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (words, confirm) = match words.as_slice() {
        [rest @ .., "--confirm", value] => (rest, Some(*value)),
        all => (all, None),
    };
    let confirmed = |value: &str, order: Order| match confirm {
        _ if flavor == "dev" => Ok(order),
        Some(said) if said == value => Ok(order),
        _ => Err(format!("in {flavor}, add --confirm {value}\n")),
    };
    match words {
        ["list"] => Ok(Order::List),
        ["dead"] => Ok(Order::Dead),
        ["retry", id] => confirmed(id, Order::Retry((*id).to_owned())),
        ["drop", id] => confirmed(id, Order::Drop((*id).to_owned())),
        _ => Err(USAGE.into()),
    }
}

async fn list(core: &Core, states: &[i64]) -> Result<String, Error> {
    let rows = core.run(LIST, &[states.to_vec().into(), SHOWN.into()]).await?.rows()?;
    let mut text = String::new();
    for row in &rows {
        // Writing into a String cannot fail.
        let _ = write!(
            text,
            "{}  {}  {}  {}  tries {} left {}",
            row.get::<String>(ID)?,
            row.get::<String>(NAME)?,
            row.get::<String>(LISTENER)?,
            word(row.get(STATE)?),
            row.get::<i64>(ATTEMPT)?,
            row.get::<i64>(LEFT)?,
        );
        if let Some(error) = row.get::<Option<String>>(ERROR)? {
            let _ = write!(text, "  {error}");
        }
        if let Some(message) = row.get::<Option<String>>(MESSAGE)?.filter(|_| states == [DEAD]) {
            let _ = write!(text, ": {}", message.replace('\n', " "));
        }
        text.push('\n');
    }
    if rows.is_empty() {
        text.push_str("no deliveries\n");
    }
    Ok(text)
}

/// Whether a delivery that could be dropped held its key, from its state at the
/// look before. One that ran then was no longer running at the drop: it ended for
/// a new try, which does not wait for the lock of the counter.
fn held_its_key(was: i64) -> bool {
    was != HELD && was != DEAD
}

/// Runs a dead one again, or drops one that does not run. Under the lock of the
/// counter, so the order of its key stays right.
async fn change(core: &Core, id: &str, retry: bool) -> Result<bool, Error> {
    let transaction = core.begin().await?;
    lock(&transaction).await?;
    let rows = transaction.run(ONE, None, &[id.into()]).await?.rows()?;
    let Some(row) = rows.first() else { return Ok(false) };
    let (listener, tenant, key): (String, String, String) = (row.get(LISTENER)?, row.get(TENANT)?, row.get(KEY)?);
    let was: i64 = row.get(STATE)?;
    let changed = if retry {
        let busy = !key.is_empty() && {
            let args = [listener.as_str().into(), tenant.as_str().into(), key.as_str().into()];
            !transaction.run(BUSY_KEY, None, &args).await?.rows()?.is_empty()
        };
        let state = if busy { HELD } else { READY };
        transaction.run(REVIVE, None, &[id.into(), state.into()]).await?.count()?
    } else {
        let count = transaction.run(DROP, None, &[id.into()]).await?.count()?;
        // One that held its key frees it.
        if count == 1 && !key.is_empty() && held_its_key(was) {
            release(&transaction, &listener, &tenant, &key).await?;
        }
        count
    };
    transaction.commit().await?;
    core.ready.notify_one();
    Ok(changed == 1)
}

fn done(changed: bool, yes: &str, no: &str) -> (i64, String) {
    if changed { (0, format!("{yes}\n")) } else { (1, format!("{no}\n")) }
}

async fn follow(core: Arc<Core>, order: Order) -> Result<(i64, String), Error> {
    core.store.load().await?;
    Ok(match order {
        Order::List => (0, list(&core, &[HELD, WAITING, READY, RUNNING]).await?),
        Order::Dead => (0, list(&core, &[DEAD]).await?),
        Order::Retry(id) => done(change(&core, &id, true).await?, "it runs again", "no dead delivery has this id"),
        Order::Drop(id) => {
            let changed = change(&core, &id, false).await?;
            done(changed, "the delivery is removed", "no delivery with this id can be removed; a running one cannot")
        }
    })
}

pub(crate) fn command(call: Call<Arc<Core>>) -> Work {
    let core = call.instance().clone();
    let asked = call.args().and_then(|args| {
        let list = args.list(2)?;
        let words = (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect::<Result<Vec<_>, _>>()?;
        Ok((words, args.text(3)?.to_owned()))
    });
    Box::pin(async move {
        let (words, flavor) = asked?;
        let (exit, text) = match parse(&words, &flavor) {
            Ok(order) => match follow(core.clone(), order).await {
                Ok(done) => done,
                // Without the tables, say what to run, as the start does.
                Err(error) => {
                    crate::run::tables(&core).await?;
                    return Err(error);
                }
            },
            Err(usage) => (2, usage),
        };
        Ok(Reply::Value(Val::list([Val::Int(exit), Val::Text(text)])))
    })
}

#[cfg(test)]
mod tests {
    use super::{Order, held_its_key, parse};
    use crate::state::{DEAD, HELD, READY, RUNNING, WAITING};

    #[test]
    fn a_dropped_delivery_that_held_its_key_frees_it() {
        // RUNNING: it was running at the look and waited for a new try at the drop.
        assert!([READY, WAITING, RUNNING].into_iter().all(held_its_key));
        assert!(![HELD, DEAD].into_iter().any(held_its_key));
    }

    #[test]
    fn a_change_outside_dev_needs_its_id_again() {
        let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(parse(&words("retry a"), "dev"), Ok(Order::Retry("a".into())));
        assert!(parse(&words("drop a"), "release").is_err());
        assert_eq!(parse(&words("drop a --confirm a"), "release"), Ok(Order::Drop("a".into())));
    }
}
