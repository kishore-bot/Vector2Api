//! Receives messages, stores them and settles them at the broker.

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

/// Stores and settles one batch in its order. At the first message that must
/// come again, it and all after it are given back, so none is passed over.
/// Gives whether that happened.
async fn batch<D: Driver>(
    core: &Core<D>,
    link: &D::Link,
    halt: &Halt,
    messages: Vec<Received<<D::Link as Link>::Token>>,
) -> bool {
    let mut messages = messages.into_iter();
    for message in messages.by_ref() {
        let refused = match take(core, &message).await {
            Taken::Stored => None,
            Taken::Never(why) => Some(why),
            Taken::Again(error) => {
                let text = format!("a message could not be stored ({}), it comes again", error.code());
                core.warn_rarely("store", &text);
                let rest = std::iter::once(message.token).chain(messages.map(|m| m.token)).collect();
                if let Err(fault) = link.later(rest).await {
                    core.warn_rarely("later", fault.text());
                    halt.set();
                }
                return true;
            }
        };
        if let Some(why) = refused {
            core.warn_rarely("drop", &format!("a message from {} was dropped: {why}", message.source.escape_debug()));
        }
        if let Err(fault) = link.ack(message.token, refused.is_some()).await {
            // It comes again and is found to be stored.
            core.warn_rarely("ack", fault.text());
            halt.set();
            return false;
        }
    }
    false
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
                let again = batch(core, link, halt, messages).await;
                if let Err(fault) = link.flush().await {
                    // What was not recorded comes again and is found to be stored.
                    core.warn_rarely("flush", fault.text());
                }
                if again {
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
