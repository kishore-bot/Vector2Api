//! Giving a flow: what a module author gets, and the calls of the engine for it,
//! on its own threads.

use std::cell::RefCell;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use v2_abi::{Answer, CANCELLED, OK};
use v2_flow::SendError;

use super::{Denied, Sender, block, pipe};
use crate::answer;
use crate::args::Args;
use crate::error::Error;
use crate::instance::{Instance, Start, not_open};
use crate::module::Module;
use crate::value::Val;
use crate::worker::{Cmd, Inbox};

/// Where the work of a flow sends its items.
pub struct Out {
    /// Shared with the task that runs the work, which ends the flow with what
    /// the work returns. So dropping `Out` ends nothing.
    sender: Rc<RefCell<Option<Sender>>>,
}

impl Out {
    pub(crate) fn new(sender: Rc<RefCell<Option<Sender>>>) -> Self {
        Self { sender }
    }

    /// Sends one item. Waits while the reader is behind.
    ///
    /// When the reader stops, the work is dropped at its next wait, so most work
    /// never sees an error here.
    ///
    /// # Errors
    /// The reader left, the flow has ended, or the item has more than 16 MiB.
    pub async fn send(&mut self, item: impl Into<Val>) -> Result<(), Error> {
        let mut item = Some(item.into());
        let sender = &self.sender;
        poll_fn(|cx| match sender.borrow_mut().as_mut() {
            Some(sender) => sender.poll_send(cx, &mut item),
            None => Poll::Ready(Err(SendError::Closed)),
        })
        .await
        .map_err(|error| match error {
            SendError::Closed => Error::cancelled(),
            SendError::TooLarge(_) => Error::refused("E_TOO_LARGE", error.to_string()),
        })
    }

    /// Whether nobody will read what is sent from now on.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.sender.borrow().as_ref().is_none_or(Sender::is_closed)
    }
}

/// The answer of an ask for a flow that is not there. A failure, so it never
/// looks like the end of the flow.
fn gone() -> Answer {
    Error::refused("E_NOT_FOUND", "no such flow: it has ended, failed or was closed").into_answer()
}

fn number_at(args: Args<'_>, index: usize) -> Option<u64> {
    // A number is a bit pattern, so the top bit may be set.
    args.int(index).ok().map(|number| number as u64)
}

impl<M: Module> Instance<M> {
    /// Opens a flow: the number is the answer, at once. The work starts on the
    /// thread of the instance.
    pub(crate) fn flow_start(&self, index: u32, buffer: usize, args: Args<'_>) -> Answer {
        let (Some(_), Some(inbox)) = (&self.state, &self.inbox) else {
            return not_open();
        };
        let Ok(args) = args.keep() else {
            return Error::refused("too_long", "the arguments are too long").into_answer();
        };
        let (sender, reader) = pipe(buffer);
        let Some(number) = inbox.flows.insert(reader) else {
            return Error::refused("E_UNAVAILABLE", "too many flows are open, try again later").into_answer();
        };
        match inbox.push(Cmd::FlowOpen { number, index, args, sender }) {
            Ok(()) => block::number(number),
            // The thread has stopped: the module is closing.
            Err(_) => {
                inbox.flows.close(number);
                Error::cancelled().into_answer()
            }
        }
    }

    /// `[number, max]`: answered at once when items are ready, else the thread of
    /// the instance waits for them.
    pub(crate) fn flow_next(&self, args: Args<'_>, ticket: u64) -> Start {
        let Some(inbox) = &self.inbox else {
            return Start::Now(gone());
        };
        let (Some(number), Ok(max)) = (number_at(args, 0), args.int(1)) else {
            let error = Error::refused("bad_arguments", "a flow is asked with [number, max]");
            return Start::Now(error.into_answer());
        };
        let max = usize::try_from(max).unwrap_or(1).max(1);
        ask_flow(inbox, number, max, ticket)
    }

    /// `[number]`: ends the flow. An ask that waits is answered by the thread.
    pub(crate) fn flow_close(&self, args: Args<'_>) -> Start {
        if let (Some(inbox), Some(number)) = (&self.inbox, number_at(args, 0)) {
            inbox.close_flow(number);
        }
        Start::Now(answer::empty(OK))
    }
}

fn ask_flow(inbox: &Inbox, number: u64, max: usize, ticket: u64) -> Start {
    let mut reader = match inbox.flows.take(number) {
        Ok(reader) => reader,
        Err(Denied::Gone) => return Start::Now(gone()),
        Err(Denied::Busy) => {
            let error = Error::refused("E_CONFLICT", "this flow is asked already: one ask at a time");
            return Start::Now(error.into_answer());
        }
    };
    // No lock is held. A read that takes items wakes the work that waits for room.
    let mut cx = Context::from_waker(Waker::noop());
    if let Poll::Ready((answer, over)) = block::poll(&mut reader, &mut cx, max) {
        if over {
            inbox.flows.close(number);
            drop(reader);
        } else {
            inbox.flows.put_back(number, reader);
        }
        return Start::Now(answer);
    }
    match inbox.push(Cmd::FlowNext { ticket, number, max, reader }) {
        Ok(()) => Start::Later,
        // The module is closing, and its flows are ending.
        Err(_) => Start::Now(answer::empty(CANCELLED)),
    }
}
