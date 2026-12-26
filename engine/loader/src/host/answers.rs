//! The answers that a module gives, each to whoever waits for its ticket.

use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::atomic::Ordering::Relaxed;

use v2_abi::{Answer, Done, DoneFn, level};

use super::{Core, Owner};
use crate::flows::{self, To};
use crate::waiter::{Pending, SendPtr, Waiter};

/// What came back for a batch, worked out under the lock and done after it.
enum Delivery {
    Wait(Waiter, Answer),
    Drop(Answer),
    Forward(SendPtr, DoneFn, u64, SendPtr, Answer),
    /// The answer of an ask for the items of a flow.
    Next(u64, To, Answer),
}

/// Passes the answer of an ask on to the module that asked, and ends the ask.
pub(crate) fn forward(to: SendPtr, done: DoneFn, ticket: u64, asker: SendPtr, answer: Answer) {
    // SAFETY: the asker is alive, because its free waits for this ask.
    let asker = unsafe { &*asker.0.cast::<Core>() };
    // Before the answer goes on: the module may reuse the number after it.
    asker.link_end(ticket);
    let mut item = ManuallyDrop::new(Done { ticket, answer });
    // SAFETY: `to` is that module, open until this ask ends. `done` moves the
    // item out, so the answer is its memory from here and is not dropped here.
    // Any thread may call it, also for a cancelled ask and while the module
    // closes; it catches its own panics, and no lock is held.
    unsafe { done(to.0, ptr::from_mut(&mut *item), 1) };
    asker.asks_end();
}

impl Core {
    /// Passes on the answer of an engine service ask to the module that asked, and
    /// ends the ask. Only the completer of the service calls it, once.
    pub(crate) fn finish_ask(&self, ticket: u64, owner: Owner, answer: Answer) {
        self.link_end(ticket);
        let mut item = ManuallyDrop::new(Done { ticket, answer });
        // SAFETY: the owner is the module that asked, open while its ask is counted;
        // the receiver moves the item out, so it is not dropped here.
        unsafe { (owner.done)(owner.instance.0, ptr::from_mut(&mut *item), 1) };
        self.asks_end();
    }

    /// Takes a batch of answers. Each ticket is looked up once. A ticket that is
    /// unknown, late or repeated is dropped, and logged once.
    pub(super) fn receive(&self, batch: Vec<Done>) {
        let mut work = Vec::with_capacity(batch.len());
        let mut unknown = false;
        {
            let mut tickets = self.lock();
            for done in batch {
                work.push(match tickets.remove(done.ticket) {
                    Some(Pending::Waiting(waiter)) => Delivery::Wait(waiter, done.answer),
                    Some(Pending::Abandoned) => Delivery::Drop(done.answer),
                    Some(Pending::Forward { to, done: give, ticket, asker }) => {
                        Delivery::Forward(to, give, ticket, asker, done.answer)
                    }
                    Some(Pending::Next { flow, to }) => Delivery::Next(flow, to, done.answer),
                    None => {
                        unknown = true;
                        Delivery::Drop(done.answer)
                    }
                });
            }
        }
        if unknown && !self.unknown_seen.swap(true, Relaxed) {
            self.log(level::WARN, "answered a ticket that is unknown or finished; ignored");
        }
        // No lock is held here: answers may free memory of a module, and a
        // forwarded answer calls into another module.
        for delivery in work {
            match delivery {
                Delivery::Wait(waiter, answer) => waiter.deliver(answer),
                Delivery::Drop(answer) => drop(answer),
                Delivery::Forward(to, done, ticket, asker, answer) => forward(to, done, ticket, asker, answer),
                Delivery::Next(flow, to, answer) => {
                    // The table first, so the next ask of the reader is let in.
                    flows::settle(&self.registry, flow, &answer);
                    to.deliver(answer);
                }
            }
        }
    }
}
