//! The flows on the thread of the instance. One task for each flow runs the work
//! and also waits for the items of an ask that found none ready. So a block
//! costs no task of its own.
//!
//! An ask that waits is ended before its reader is dropped: closing a pipe wakes
//! its sender, not the one that waits to read.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use tokio::task::{AbortHandle, spawn_local};

use super::{Out, Receiver, Sender, block};
use crate::arena::Arena;
use crate::ask::AsyncHost;
use crate::call::{Call, Guarded, Work};
use crate::error::Error;
use crate::local::{Local, cancelled};
use crate::module::{Module, Run};

/// An ask that waits for items.
struct Waiting {
    ticket: u64,
    max: usize,
    reader: Receiver,
}

/// What the thread and the task of a flow share.
#[derive(Default)]
struct Parked {
    ask: RefCell<Option<Waiting>>,
    /// The task, to poll it again when an ask arrives.
    task: Cell<Option<Waker>>,
}

impl Parked {
    fn wake(&self) {
        if let Some(waker) = self.task.take() {
            waker.wake();
        }
    }
}

/// A flow whose work runs.
pub(crate) struct Driver {
    task: AbortHandle,
    parked: Rc<Parked>,
}

/// The task of one flow.
struct Drive<M: Module> {
    number: u64,
    work: Option<Guarded>,
    sender: Rc<RefCell<Option<Sender>>>,
    parked: Rc<Parked>,
    local: Rc<Local<M>>,
}

impl<M: Module> Future for Drive<M> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        this.parked.task.set(Some(cx.waker().clone()));
        if let Some(work) = &mut this.work
            && let Poll::Ready(result) = Pin::new(work).poll(cx)
        {
            this.work = None;
            let sender = this.sender.borrow_mut().take();
            if let Some(sender) = sender {
                match result {
                    Ok(_) => sender.finish(),
                    Err(error) => sender.fail(error),
                }
            }
        }
        // Taken out, so nothing is borrowed while the pipe wakes or the engine is told.
        let ask = this.parked.ask.borrow_mut().take();
        if let Some(ask) = ask
            && let Some(ask) = this.local.try_serve(this.number, ask, cx)
        {
            *this.parked.ask.borrow_mut() = Some(ask);
        }
        // Once the work has ended, every ask is ready at once, so it needs no task.
        if this.work.is_none() && this.parked.ask.borrow().is_none() {
            this.local.drivers.borrow_mut().remove(&this.number);
            return Poll::Ready(());
        }
        Poll::Pending
    }
}

impl<M: Module> Local<M> {
    /// Starts the work of a flow service.
    pub(crate) fn flow_open(self: &Rc<Self>, number: u64, index: u32, args: Arena, sender: Sender) {
        // Closed before it started: the work never runs.
        if self.closed.get() || !self.inbox.flows.contains(number) {
            return;
        }
        let run = match M::SERVICES.get(index as usize).map(|service| &service.run) {
            Some(Run::Flow(run)) => *run,
            _ => return sender.fail(Error::failed("not_a_flow", "the service gives no flow")),
        };
        let Some(state) = self.state.clone() else {
            return sender.fail(Error::failed("not_open", "the module did not open; see the log for the reason"));
        };
        let call = Call::new(state, AsyncHost::new(Rc::clone(self.asks())), args);
        self.run_flow(number, sender, move |out| run(call, out));
    }

    /// Runs `start` and then its work, as the task of the flow `number`.
    pub(crate) fn run_flow(self: &Rc<Self>, number: u64, sender: Sender, start: impl FnOnce(Out) -> Work) {
        let sender = Rc::new(RefCell::new(Some(sender)));
        let out = Out::new(Rc::clone(&sender));
        // The service function itself may panic before it returns its work.
        let work = match panic::catch_unwind(AssertUnwindSafe(|| start(out))) {
            Ok(work) => work,
            Err(payload) => {
                let sender = sender.borrow_mut().take();
                if let Some(sender) = sender {
                    sender.fail(Error::panicked(payload.as_ref()));
                }
                return;
            }
        };
        let parked = Rc::new(Parked::default());
        let drive = Drive {
            number,
            work: Some(Guarded(work)),
            sender,
            parked: Rc::clone(&parked),
            local: Rc::clone(self),
        };
        let task = spawn_local(drive).abort_handle();
        // The task runs only when this thread waits, so the entry is there first.
        self.drivers.borrow_mut().insert(number, Driver { task, parked });
    }

    /// Reads for an ask that waits. Gives it back while there is nothing to read.
    fn try_serve(&self, number: u64, mut ask: Waiting, cx: &mut Context<'_>) -> Option<Waiting> {
        let Poll::Ready((answer, over)) = block::poll(&mut ask.reader, cx, ask.max) else {
            return Some(ask);
        };
        // The reader is back before the answer goes out, so the next ask finds it.
        if over {
            self.inbox.flows.close(number);
            drop(ask.reader);
        } else {
            self.inbox.flows.put_back(number, ask.reader);
        }
        self.reply(ask.ticket, answer);
        self.inbox.wake.notify_one();
        None
    }

    /// An ask that found nothing ready on the thread of the engine.
    pub(crate) fn flow_wait(self: &Rc<Self>, ticket: u64, number: u64, max: usize, reader: Receiver) {
        let ask = Waiting { ticket, max, reader };
        if self.closed.get() || !self.inbox.flows.contains(number) {
            self.reply(ticket, cancelled());
            drop(ask);
            return;
        }
        if let Some(driver) = self.drivers.borrow().get(&number) {
            *driver.parked.ask.borrow_mut() = Some(ask);
            driver.parked.wake();
            return;
        }
        // The work has ended since, so the read is ready now.
        let mut cx = Context::from_waker(Waker::noop());
        if let Some(ask) = self.try_serve(number, ask, &mut cx) {
            self.inbox.flows.close(number);
            let error = Error::failed("flow_dropped", "the flow has no work left");
            self.reply(ask.ticket, error.into_answer());
        }
    }

    /// Nobody waits for this ask any more. The flow and its items stay.
    pub(crate) fn flow_cancel(&self, ticket: u64) {
        let found = self.drivers.borrow().iter().find_map(|(number, driver)| {
            let mut ask = driver.parked.ask.borrow_mut();
            ask.take_if(|waiting| waiting.ticket == ticket).map(|ask| (*number, ask))
        });
        if let Some((number, ask)) = found {
            self.inbox.flows.put_back(number, ask.reader);
            self.reply(ticket, cancelled());
        }
    }

    /// The reader left: the waiting ask is answered, then its reader and the work
    /// are dropped.
    pub(crate) fn flow_stop(&self, number: u64) {
        let driver = self.drivers.borrow_mut().remove(&number);
        if let Some(driver) = driver {
            self.stop(driver);
        }
    }

    /// The module closes: every flow ends.
    pub(crate) fn flow_stop_all(&self) {
        let drivers: Vec<Driver> = self.drivers.borrow_mut().drain().map(|(_, driver)| driver).collect();
        for driver in drivers {
            self.stop(driver);
        }
        self.inbox.flows.close_all();
    }

    fn stop(&self, driver: Driver) {
        let ask = driver.parked.ask.borrow_mut().take();
        if let Some(ask) = ask {
            self.reply(ask.ticket, cancelled());
            drop(ask.reader);
        }
        // The task is not running: this thread runs one thing at a time. It is
        // dropped before it is polled again, with its work and its sender.
        driver.task.abort();
    }
}
