//! The state of an instance on its own thread: the calls that run, wait and end.
//! Only this thread touches it, so the cells are enough and no lock is needed.
//!
//! Each admitted call gets exactly one answer. The answer goes out from whichever
//! of these comes first: the call finishes, `cancel` finds it, or `close` ends it.
//! Whoever removes the call from `running` (or `waiting`) owns its answer.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::Arc;

use tokio::task::{AbortHandle, spawn_local};
use v2_abi::{Answer, Done};

use crate::ask::{AskTable, AsyncHost};
use crate::call::{Call, Guarded};
use crate::error::Error;
use crate::flow::Driver;
use crate::host::Host;
use crate::module::{Module, Run};
use crate::reply::{Reply, answer_of};
use crate::stop;
use crate::worker::{Cmd, Inbox, Queued};

pub(crate) struct Local<M: Module> {
    /// `None` when `open` failed. Then every call is answered with an error.
    pub(crate) state: Option<Arc<M::Instance>>,
    host: Host,
    pub(crate) inbox: Arc<Inbox>,
    asks: Rc<AskTable>,
    /// The flows with work that runs, by their number.
    pub(crate) drivers: RefCell<HashMap<u64, Driver>>,
    /// Answers to give to the engine at the end of the batch.
    outbox: RefCell<Vec<Done>>,
    running: RefCell<HashMap<u64, AbortHandle>>,
    waiting: RefCell<VecDeque<Queued>>,
    pub(crate) closed: Cell<bool>,
    /// The ticket of `close`. The thread answers it, once nothing is left.
    last: Cell<Option<u64>>,
    /// The ticket of `stopped`, until the work that asked for the stop has ended.
    stop: Cell<Option<u64>>,
}

impl<M: Module> Local<M> {
    pub(crate) fn new(state: Option<Arc<M::Instance>>, host: Host, inbox: Arc<Inbox>, open: Done) -> Self {
        Self {
            state,
            host,
            inbox,
            asks: Rc::new(AskTable::new(host)),
            outbox: RefCell::new(vec![open]),
            running: RefCell::new(HashMap::new()),
            waiting: RefCell::new(VecDeque::new()),
            drivers: RefCell::new(HashMap::new()),
            closed: Cell::new(false),
            last: Cell::new(None),
            stop: Cell::new(None),
        }
    }

    /// Gives all answers of the batch to the engine, in one call.
    pub(crate) fn flush(&self) {
        let mut items = mem::take(&mut *self.outbox.borrow_mut());
        if !items.is_empty() {
            self.host.answer_all(&mut items);
        }
    }

    pub(crate) fn host(&self) -> Host {
        self.host
    }

    pub(crate) fn asks(&self) -> &Rc<AskTable> {
        &self.asks
    }

    pub(crate) fn last(&self) -> Option<u64> {
        self.last.get()
    }

    pub(crate) fn apply(self: &Rc<Self>, cmd: Cmd) {
        match cmd {
            Cmd::Start(queued) => self.start(queued),
            Cmd::Cancel(ticket) => self.cancel(ticket),
            Cmd::Answer(done) => self.asks.deliver(done),
            Cmd::Close(ticket) => self.close(ticket),
            Cmd::Stopping => stop::begin(),
            Cmd::Stopped(ticket) => {
                self.stop.set(Some(ticket));
                stop::end();
            }
            Cmd::FlowOpen { number, index, args, sender } => self.flow_open(number, index, args, sender),
            Cmd::FlowNext { ticket, number, max, reader } => self.flow_wait(ticket, number, max, reader),
            Cmd::FlowClose(number) => self.flow_stop(number),
            Cmd::Release(flow) => drop(flow),
        }
    }

    /// Whether the engine waits for the answer of `stopped`.
    pub(crate) fn waits_for_stop(&self) -> bool {
        self.stop.get().is_some()
    }

    /// Answers `stopped` once no work holds it up.
    pub(crate) fn check_stopped(&self) {
        if !self.inbox.held() {
            self.answer_stop();
        }
    }

    fn answer_stop(&self) {
        if let Some(ticket) = self.stop.take() {
            self.reply(ticket, Answer::EMPTY);
        }
    }

    /// Queues an answer that is not the answer of a call.
    pub(crate) fn reply(&self, ticket: u64, answer: Answer) {
        self.outbox.borrow_mut().push(Done { ticket, answer });
    }

    /// Queues the answer of a call, and gives its place in the budget back.
    fn answer_call(&self, ticket: u64, answer: Answer) {
        self.inbox.release();
        self.reply(ticket, answer);
    }

    fn start(self: &Rc<Self>, queued: Queued) {
        if self.closed.get() {
            self.answer_call(queued.ticket, cancelled());
            return;
        }
        if self.running.borrow().len() < M::RUNNING {
            self.spawn(queued);
            return;
        }
        let mut waiting = self.waiting.borrow_mut();
        if waiting.len() < M::WAITING {
            waiting.push_back(queued);
            return;
        }
        drop(waiting);
        let busy = Error::refused("E_UNAVAILABLE", "too many calls at once, try again later");
        self.answer_call(queued.ticket, busy.into_answer());
    }

    /// Starts the work of a call on this thread.
    fn spawn(self: &Rc<Self>, queued: Queued) {
        let Queued { ticket, index, args } = queued;
        let run = match M::SERVICES.get(index as usize).map(|service| &service.run) {
            Some(Run::Later(run)) => *run,
            _ => {
                let error = Error::failed("not_async", "the service is not an async one");
                self.answer_call(ticket, error.into_answer());
                return;
            }
        };
        let Some(state) = self.state.clone() else {
            let error = Error::failed("not_open", "the module did not open; see the log for the reason");
            self.answer_call(ticket, error.into_answer());
            return;
        };
        let call = Call::new(state, AsyncHost::new(Rc::clone(&self.asks)), args);
        // The service function itself may panic before it returns its work.
        let work = match panic::catch_unwind(AssertUnwindSafe(|| run(call))) {
            Ok(work) => work,
            Err(payload) => {
                self.answer_call(ticket, Error::panicked(payload.as_ref()).into_answer());
                return;
            }
        };
        let me = Rc::clone(self);
        let task = spawn_local(async move {
            let result = Guarded(work).await;
            me.finish(ticket, result);
        });
        self.running.borrow_mut().insert(ticket, task.abort_handle());
    }

    /// A call's work ended. A call that was cancelled or closed has no entry left,
    /// and its answer already went out.
    fn finish(self: &Rc<Self>, ticket: u64, result: Result<Reply, Error>) {
        let entry = self.running.borrow_mut().remove(&ticket);
        if entry.is_none() {
            return;
        }
        let answer = match result {
            // The flow of an answer is made only for a call that still waits.
            Ok(Reply::Flow(feed)) => self.feed(feed),
            result => answer_of(result),
        };
        self.answer_call(ticket, answer);
        self.pump();
        self.inbox.wake.notify_one();
    }

    /// Starts waiting calls while there is room for them.
    fn pump(self: &Rc<Self>) {
        while self.running.borrow().len() < M::RUNNING {
            let next = self.waiting.borrow_mut().pop_front();
            match next {
                Some(queued) => self.spawn(queued),
                None => break,
            }
        }
    }

    /// Stops the work of the call. Its answer is `CANCELLED`, unless it already went out.
    fn cancel(self: &Rc<Self>, ticket: u64) {
        let running = self.running.borrow_mut().remove(&ticket);
        if let Some(handle) = running {
            handle.abort();
            self.answer_call(ticket, cancelled());
            self.pump();
            return;
        }
        let position = self.waiting.borrow().iter().position(|queued| queued.ticket == ticket);
        if let Some(position) = position {
            let removed = self.waiting.borrow_mut().remove(position);
            drop(removed);
            self.answer_call(ticket, cancelled());
            return;
        }
        self.flow_cancel(ticket);
    }

    /// Ends every call. The answer to `close` itself is left to the thread.
    fn close(&self, ticket: u64) {
        self.closed.set(true);
        // Commands still queued: each one that waits for an answer gets it here.
        for cmd in self.inbox.stop() {
            match cmd {
                Cmd::Start(queued) => self.answer_call(queued.ticket, cancelled()),
                Cmd::FlowNext { ticket, .. } => self.reply(ticket, cancelled()),
                // The host may still be called: `close` is not answered yet.
                Cmd::Release(flow) => drop(flow),
                Cmd::Stopped(ticket) => self.reply(ticket, Answer::EMPTY),
                Cmd::Stopping
                | Cmd::Cancel(_) | Cmd::Answer(_) | Cmd::Close(_) | Cmd::FlowOpen { .. } | Cmd::FlowClose(_) => {}
            }
        }
        self.flow_stop_all();
        let running: Vec<(u64, AbortHandle)> = self.running.borrow_mut().drain().collect();
        let waiting: Vec<Queued> = self.waiting.borrow_mut().drain(..).collect();
        for (call, handle) in running {
            handle.abort();
            self.answer_call(call, cancelled());
        }
        for queued in waiting {
            self.answer_call(queued.ticket, cancelled());
        }
        // Each ticket gets one answer, also when the work did not end in time.
        self.answer_stop();
        self.last.set(Some(ticket));
    }
}

pub(crate) fn cancelled() -> Answer {
    Error::cancelled().into_answer()
}
