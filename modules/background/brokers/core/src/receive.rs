//! Receives messages, stores them and settles them at the broker.

use v2_sdk::Error;

use crate::accept::{self, Event};
use crate::link::{Driver, Link, Received};
use crate::run::{Core, Halt, LONGEST, SHORTEST};

/// Whether an error of storing says that the message itself is wrong. Anything
/// else (a full queue, a database that is down) may work later.
fn poison(error: &Error) -> bool {
    ["E_VALIDATION", "E_TOO_LARGE"].contains(&error.code())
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
        let found: Result<Event, &str> = accept::read(&core.config, &message);
        let refused = match found {
            Err(why) => Some(why),
            Ok(event) => match accept::store(core, event).await {
                Ok(()) => None,
                Err(error) if poison(&error) => Some("events.publish/1 refused it"),
                Err(error) => {
                    let text = format!("a message could not be stored ({}), it comes again", error.code());
                    core.warn_rarely("store", &text);
                    let rest = std::iter::once(message.token).chain(messages.map(|m| m.token)).collect();
                    if let Err(fault) = link.later(rest).await {
                        core.warn_rarely("later", fault.text());
                        halt.set();
                    }
                    return true;
                }
            },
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
