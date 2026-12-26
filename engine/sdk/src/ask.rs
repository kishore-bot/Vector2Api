//! Asks to other modules: `host.ask(remote, args).await`. The answer comes back
//! through `done` and is matched by its ticket.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::MaybeUninit;
use std::rc::Rc;

use tokio::sync::oneshot;
use v2_abi::{Answer, Done, NOW};

use crate::arena::Arena;
use crate::error::Error;
use crate::host::Host;
use crate::module::Remote;
use crate::reply::Reply;
use crate::value::Val;

/// The asks of one instance that wait for an answer. Only the thread of the
/// instance uses it.
pub(crate) struct AskTable {
    host: Host,
    pending: RefCell<HashMap<u64, oneshot::Sender<Answer>>>,
    next: Cell<u64>,
}

impl AskTable {
    pub(crate) fn new(host: Host) -> Self {
        Self { host, pending: RefCell::new(HashMap::new()), next: Cell::new(1) }
    }

    /// Gives an answer to the ask that waits for it. An unknown ticket is ignored.
    pub(crate) fn deliver(&self, done: Done) {
        let sender = self.pending.borrow_mut().remove(&done.ticket);
        if let Some(sender) = sender {
            // The asker may have gone. Then the answer is dropped, and freed.
            let _ = sender.send(done.answer);
        }
    }
}

/// The part of the host that an async service uses. Clone it freely.
#[derive(Clone)]
pub struct AsyncHost {
    table: Rc<AskTable>,
}

impl AsyncHost {
    pub(crate) fn new(table: Rc<AskTable>) -> Self {
        Self { table }
    }

    /// Asks another module and waits for its answer. An error answer of the other
    /// module comes back as `Err`. Dropping the future cancels the ask.
    pub async fn ask(&self, remote: Remote, args: Val) -> Result<Reply, Error> {
        let table = &*self.table;
        let arena = Arena::new(&args).map_err(|_| Error::refused("too_long", "the arguments are too long"))?;
        let ticket = table.next.get();
        table.next.set(ticket.wrapping_add(1));
        let (sender, receiver) = oneshot::channel();
        table.pending.borrow_mut().insert(ticket, sender);
        let guard = AskGuard { table, ticket };

        let mut out = MaybeUninit::<Answer>::uninit();
        let root = arena.root();
        if table.host.start(remote, root, ticket, out.as_mut_ptr()) == NOW {
            // Answered at once: no answer comes through `done`, so nothing to cancel.
            table.pending.borrow_mut().remove(&ticket);
            // SAFETY: the engine filled `out` for a `NOW` answer.
            let answer = unsafe { out.assume_init() };
            return Reply::from_answer(&answer);
        }
        drop(arena);
        let answered = receiver.await;
        drop(guard);
        match answered {
            Ok(answer) => Reply::from_answer(&answer),
            Err(_) => Err(Error::failed("no_answer", "the other module did not answer")),
        }
    }
}

/// Cancels an ask that is dropped before its answer comes.
struct AskGuard<'a> {
    table: &'a AskTable,
    ticket: u64,
}

impl Drop for AskGuard<'_> {
    fn drop(&mut self) {
        // Still waiting: the answer has not come, so tell the engine.
        let waiting = self.table.pending.borrow_mut().remove(&self.ticket).is_some();
        if waiting {
            self.table.host.cancel(self.ticket);
        }
    }
}
