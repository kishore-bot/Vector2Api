//! The thread of an instance that has async services: one own thread with a
//! current_thread runtime. Calls and answers travel in batches, so one wake-up
//! serves all that arrived together, in both directions.
//!
//! No lock is held while the engine is called: the lock only guards the queue.

use std::io;
use std::mem;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;
use tokio::task::LocalSet;
use v2_abi::{Answer, Done};

use crate::arena::Arena;
use crate::ask::{self, AsyncHost};
use crate::call::{Guarded, Work};
use crate::flow::{Flow, Flows, Receiver, Sender};
use crate::host::{Host, Level};
use crate::local::Local;
use crate::module::Module;
use crate::reply::Reply;
use crate::stop;

/// A call that waits to be started on the thread of its instance.
pub(crate) struct Queued {
    pub(crate) ticket: u64,
    pub(crate) index: u32,
    pub(crate) args: Arena,
}

/// Something for the thread to do.
pub(crate) enum Cmd {
    Start(Queued),
    Cancel(u64),
    /// An answer of another module, to an ask of this instance.
    Answer(Done),
    Close(u64),
    /// The stop of the app has begun.
    Stopping,
    /// The engine waits, with this ticket, for the work that asked for the stop.
    Stopped(u64),
    /// A flow was opened: its work starts.
    FlowOpen { number: u64, index: u32, args: Arena, sender: Sender },
    /// An ask for items that found none ready, with the reader to wait on.
    FlowNext { ticket: u64, number: u64, max: usize, reader: Receiver },
    /// The reader of a flow left.
    FlowClose(u64),
    /// A flow that was handed on in an answer: the answer is freed, so the
    /// module lets go of it, on its own thread.
    Release(Flow),
}

/// The queue of commands. Once `stopped`, nothing more is queued.
struct Queue {
    cmds: Vec<Cmd>,
    stopped: bool,
}

/// The way in to the thread: a queue of commands and a wake-up.
pub(crate) struct Inbox {
    queue: Mutex<Queue>,
    pub(crate) wake: Notify,
    /// Calls that were admitted and not yet answered.
    calls: AtomicUsize,
    limit: usize,
    /// Work that a stop of the app waits for.
    holds: AtomicUsize,
    /// The flows this instance gives.
    pub(crate) flows: Flows,
}

impl Inbox {
    pub(crate) fn new(limit: usize) -> Self {
        let queue = Queue { cmds: Vec::new(), stopped: false };
        let calls = AtomicUsize::new(0);
        let holds = AtomicUsize::new(0);
        Self { queue: Mutex::new(queue), wake: Notify::new(), calls, limit, holds, flows: Flows::default() }
    }

    /// Admits one call, if fewer than `limit` are open. Each admitted call gets one
    /// answer, and then `release` is called for it.
    pub(crate) fn admit(&self) -> bool {
        self.calls
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |open| (open < self.limit).then_some(open + 1))
            .is_ok()
    }

    pub(crate) fn release(&self) {
        self.calls.fetch_sub(1, Ordering::Relaxed);
    }

    /// Makes the stop of the app wait until the hold is dropped.
    pub(crate) fn hold(self: &Arc<Self>) -> Hold {
        self.holds.fetch_add(1, Ordering::Relaxed);
        Hold(Arc::clone(self))
    }

    pub(crate) fn held(&self) -> bool {
        self.holds.load(Ordering::Acquire) > 0
    }

    /// Queues one command. After `stop` the command comes back, so that the caller
    /// can answer it: an admitted call must never be lost.
    pub(crate) fn push(&self, cmd: Cmd) -> Result<(), Cmd> {
        {
            let mut queue = self.lock();
            if queue.stopped {
                return Err(cmd);
            }
            queue.cmds.push(cmd);
        }
        self.wake.notify_one();
        Ok(())
    }

    /// Queues answers of other modules. After `stop` they are dropped, which frees them.
    pub(crate) fn push_answers(&self, answers: impl IntoIterator<Item = Done>) {
        let dropped: Vec<Done> = {
            let mut queue = self.lock();
            if queue.stopped {
                answers.into_iter().collect()
            } else {
                queue.cmds.extend(answers.into_iter().map(Cmd::Answer));
                Vec::new()
            }
        };
        drop(dropped);
        self.wake.notify_one();
    }

    /// Ends a flow of this instance: the reader is dropped here, and the thread
    /// answers an ask that waits and stops the work. Any thread may call it, also
    /// after the close of the module.
    pub(crate) fn close_flow(&self, number: u64) {
        if self.flows.close(number) {
            // After the stop every flow has ended already.
            let _ = self.push(Cmd::FlowClose(number));
        }
    }

    /// Takes all commands that arrived so far.
    pub(crate) fn take(&self) -> Vec<Cmd> {
        mem::take(&mut self.lock().cmds)
    }

    /// Stops the queue and gives back the commands that were still in it.
    pub(crate) fn stop(&self) -> Vec<Cmd> {
        let mut queue = self.lock();
        queue.stopped = true;
        mem::take(&mut queue.cmds)
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        // A panic elsewhere must not stop the calls of the instance.
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// While one lives, the stop of the app waits for this module, up to its limit.
/// Get it from [`AsyncHost::hold`], around work that must not be cut half way.
pub struct Hold(Arc<Inbox>);

impl Drop for Hold {
    fn drop(&mut self) {
        if self.0.holds.fetch_sub(1, Ordering::Release) == 1 {
            self.0.wake.notify_one();
        }
    }
}

/// Starts the thread of an instance. The first thing it does is answer `open`.
pub(crate) fn spawn<M: Module>(
    state: Option<Arc<M::Instance>>,
    host: Host,
    inbox: Arc<Inbox>,
    open: Done,
) -> io::Result<()> {
    // Built here, so that a failure is seen by the caller, not by a thread.
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    std::thread::Builder::new().name(format!("v2-{}", M::NAME)).spawn(move || {
        let local = Rc::new(Local::<M>::new(state, host, inbox, open));
        // `Ask` and `Flow` of this thread find the table of asks here.
        ask::enter(Rc::clone(local.asks()));
        stop::enter(Arc::clone(&local.inbox));
        let tasks = LocalSet::new();
        let ticket = tasks.block_on(&runtime, serve(Rc::clone(&local)));
        // Stopped tasks are dropped only here, and may still call the engine (an
        // ask that is given up). The engine frees its table after the answer, so
        // the answer comes when nothing is left.
        let inside = runtime.enter();
        drop(tasks);
        drop(local);
        ask::leave();
        stop::leave();
        drop(inside);
        drop(runtime);
        host.answer(ticket, Answer::EMPTY);
    })?;
    Ok(())
}

/// Starts [`Module::start`]. A failure or a panic of it is written to the log:
/// nothing else would show that the work ended.
fn own_work<M: Module>(state: Arc<M::Instance>, local: &Local<M>) {
    let host = AsyncHost::new(Rc::clone(local.asks()));
    // Inside the future, so that `Guarded` catches a panic of `start` itself too.
    let work: Work = Box::pin(async move {
        match M::start(state, host) {
            Some(work) => work.await,
            None => Ok(Reply::Nothing),
        }
    });
    let log = local.host();
    tokio::task::spawn_local(async move {
        if let Err(error) = stop::Tracked::new(Guarded(work)).await {
            let message = format!("{}: its own work ended: {}", M::NAME, error.message());
            log.log(Level::Error, &message);
        }
    });
}

/// The loop of the thread: wait for a wake-up, handle the batch, send the answers.
/// Ends with the ticket of `close`.
async fn serve<M: Module>(local: Rc<Local<M>>) -> u64 {
    local.flush();
    if let Some(state) = local.state.clone() {
        own_work::<M>(state, &local);
    }
    loop {
        local.inbox.wake.notified().await;
        for cmd in local.inbox.take() {
            local.apply(cmd);
        }
        if local.waits_for_stop() {
            // Tasks that were just started get their turn, and say that they wait.
            tokio::task::yield_now().await;
            local.check_stopped();
        }
        local.flush();
        if let Some(ticket) = local.last() {
            return ticket;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Inbox;

    /// What bounds the work of a module, such as answers that wait to be compressed.
    #[test]
    fn more_calls_than_the_limit_are_refused_until_one_is_answered() {
        let inbox = Inbox::new(16);
        assert!((0..16).all(|_| inbox.admit()));
        assert!(!inbox.admit(), "the seventeenth");
        inbox.release();
        assert!(inbox.admit() && !inbox.admit());
    }
}
