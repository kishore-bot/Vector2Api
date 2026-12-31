//! Receives messages, stores them and settles them at the broker.

use std::collections::HashSet;

use crate::accept::{self, Event};
use crate::intake::Taken;
use crate::link::{Driver, Link, Received};
use crate::run::{Core, Halt, LONGEST, SHORTEST};

/// The app's own way when it has one for this message, else the stored event.
async fn take<D: Driver>(core: &Core<D>, message: &Received<<D::Link as Link>::Token>) -> Taken {
    if let Some(intake) = core.intake.get()
        && let Some(taken) = intake.take(core, message).await
    {
        return taken;
    }
    let found: Result<Event, &str> = accept::read(&core.config, message, D::tenant_of);
    match found {
        Err(why) => Taken::Never(why),
        Ok(event) => accept::store(core, event).await.map_or_else(Taken::failed, |()| Taken::Stored),
    }
}

/// After so many senders could not be stored, the rest of the batch comes again
/// untried: with a database that is away each try would wait for it.
const MOST_REFUSED: usize = 3;

/// What a batch left behind.
#[derive(Default)]
struct Settled {
    /// Some messages were given back and come again.
    again: bool,
    /// Some were settled.
    moved: bool,
}

/// Stores and settles one batch in its order. A message that must come again is
/// given back, and with it what comes after it from the same tenant, so none of
/// a tenant is passed over, and what the broker records by place behind it
/// ([`Link::lane`]). The other tenants are not held up.
async fn settle<L: Link>(
    link: &L,
    halt: &Halt,
    messages: Vec<Received<L::Token>>,
    mut take: impl AsyncFnMut(&Received<L::Token>) -> Taken,
    warn: impl Fn(&'static str, &str),
) -> Settled {
    let mut settled = Settled::default();
    // All three stay empty, and cost nothing, while every message is stored.
    let mut back = Vec::new();
    let mut lanes = HashSet::new();
    let mut tenants = HashSet::new();
    for message in messages {
        if !back.is_empty() {
            let lane = link.lane(&message.token);
            let held = tenants.len() >= MOST_REFUSED
                || tenants.contains(&sender(&message))
                || lane.as_ref().is_some_and(|lane| lanes.contains(lane));
            if held {
                lanes.extend(lane);
                back.push(message.token);
                continue;
            }
        }
        let refused = match take(&message).await {
            Taken::Stored => None,
            Taken::Never(why) => Some(why),
            Taken::Again(error) => {
                warn("store", &format!("a message could not be stored ({}), it comes again", error.code()));
                tenants.insert(sender(&message));
                lanes.extend(link.lane(&message.token));
                back.push(message.token);
                continue;
            }
        };
        if let Some(why) = refused {
            warn("drop", &format!("a message from {} was dropped: {why}", message.source.escape_debug()));
        }
        if let Err(fault) = link.ack(message.token, refused.is_some()).await {
            // It comes again and is found to be stored.
            warn("ack", fault.text());
            halt.set();
            return settled;
        }
        settled.moved = true;
    }
    if !back.is_empty() {
        settled.again = true;
        if let Err(fault) = link.later(back).await {
            warn("later", fault.text());
            halt.set();
        }
    }
    settled
}

/// Whose message it is, as far as it says: its tenant, else the source that the
/// settings map to one.
fn sender<T>(message: &Received<T>) -> (bool, String) {
    match &message.tenant {
        Some(tenant) => (true, tenant.clone()),
        None => (false, message.source.clone()),
    }
}

/// Runs until `halt`; the batch in hand is finished first.
pub(crate) async fn run<D: Driver>(core: &Core<D>, link: &D::Link, halt: &Halt) {
    let mut wait = SHORTEST;
    while !halt.is_set() {
        let received = tokio::select! {
            biased;
            () = halt.wait() => return,
            received = link.receive(core.config.max_open) => received,
        };
        match received {
            Ok(messages) if messages.is_empty() => {}
            Ok(messages) => {
                let take = async |message: &Received<<D::Link as Link>::Token>| take(core, message).await;
                let settled = settle(link, halt, messages, take, |about, text| core.warn_rarely(about, text)).await;
                if let Err(fault) = link.flush().await {
                    // What was not recorded comes again and is found to be stored.
                    core.warn_rarely("flush", fault.text());
                }
                // While others move on, what was given back does not make them wait.
                if settled.again && !settled.moved {
                    halt.pause(wait).await;
                    wait = (wait * 2).min(LONGEST);
                } else {
                    wait = SHORTEST;
                }
            }
            Err(fault) => {
                core.warn_rarely("receive", &format!("nothing can be received: {}", fault.text()));
                halt.set();
            }
        }
    }
}

#[cfg(test)]
mod tests;
