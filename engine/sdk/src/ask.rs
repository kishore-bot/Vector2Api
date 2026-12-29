//! Asks to other modules: `host.ask(remote, args).await`. The answer comes back
//! through `done` and is matched by its ticket. `Ask` and `Flow` find the table
//! of the thread here, so a module carries no handle of it around.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::mem::MaybeUninit;
use std::rc::Rc;

use tokio::sync::oneshot;
use v2_abi::{Answer, Done, NOW};

use crate::arena::Arena;
use crate::error::Error;
use crate::host::Host;
use crate::module::Remote;
use crate::reply::Reply;
use crate::stop;
use crate::value::Val;

thread_local! {
    /// The table of the instance whose thread this is.
    static HERE: RefCell<Option<Rc<AskTable>>> = const { RefCell::new(None) };
}

pub(crate) fn enter(table: Rc<AskTable>) {
    HERE.set(Some(table));
}

pub(crate) fn leave() {
    drop(HERE.take());
}

/// The table of this thread.
///
/// # Errors
/// This is not the thread of an instance.
pub(crate) fn current() -> Result<Rc<AskTable>, Error> {
    HERE.with_borrow(Clone::clone).ok_or_else(|| {
        Error::failed("wrong_thread", "ask other modules from inside a service, on the thread of the module")
    })
}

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

    /// A new ticket, and where its answer will come. Never the ticket 0.
    pub(crate) fn wait_for(&self) -> (u64, oneshot::Receiver<Answer>) {
        let ticket = self.next.get();
        self.next.set(ticket.wrapping_add(1).max(1));
        let (sender, receiver) = oneshot::channel();
        self.pending.borrow_mut().insert(ticket, sender);
        (ticket, receiver)
    }

    /// Nobody waits for `ticket`: an answer that still comes is dropped. Says
    /// whether its answer had not come yet.
    pub(crate) fn forget(&self, ticket: u64) -> bool {
        self.pending.borrow_mut().remove(&ticket).is_some()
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

    pub(crate) fn engine(&self) -> Host {
        self.table.host
    }

    /// A future that ends when the stop of the app begins, at once when it has.
    ///
    /// Work of [`Module::start`](crate::Module::start) and background work that
    /// call this are waited for: the module is closed only after they return, up
    /// to the rest of `[limits] drain` (2 s at least). So they must return soon
    /// after this ends. Work that never calls it is dropped at the close. In a
    /// service call it only resolves.
    pub fn stopping(&self) -> impl Future<Output = ()> + use<> {
        stop::stopping()
    }

    /// Like [`AsyncHost::stopping`], but ends later: when the requests and the
    /// work of the app are over and nothing new comes from them. For work that
    /// sends what they left behind.
    pub fn drained(&self) -> impl Future<Output = ()> + use<> {
        stop::drained()
    }

    /// Asks another module and waits for its answer. An error answer of the other
    /// module comes back as `Err`. Dropping the future cancels the ask.
    pub async fn ask(&self, remote: Remote, args: Val) -> Result<Reply, Error> {
        let table = &*self.table;
        let arena = Arena::new(&args).map_err(|_| Error::refused("too_long", "the arguments are too long"))?;
        let (ticket, receiver) = table.wait_for();
        let guard = AskGuard { table, ticket };

        let mut out = MaybeUninit::<Answer>::uninit();
        let root = arena.root();
        if table.host.start(remote, root, ticket, out.as_mut_ptr()) == NOW {
            // Answered at once: no answer comes through `done`, so nothing to cancel.
            table.forget(ticket);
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
        if self.table.forget(self.ticket) {
            self.table.host.cancel(self.ticket);
        }
    }
}
