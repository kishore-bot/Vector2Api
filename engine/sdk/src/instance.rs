//! One instance of a module: what `open` makes, and what the calls use.
//!
//! `open` must not block. An async module answers it from the thread of the
//! instance, any other one at once: the engine takes the answer also before it has
//! the pointer.

use std::ffi::c_void;
use std::sync::Arc;

use v2_abi::{self as abi, Answer, Cell, Done};


use crate::args::Args;
use crate::error::Error;
use crate::host::Host;
use crate::module::{Module, NowFn, Run, Settings};
use crate::reply::answer_of;

#[cfg(feature = "async")]
use crate::worker::{Cmd, Inbox, Queued, spawn};

/// The state that the engine's calls find behind the pointer `open` returned.
pub(crate) struct Instance<M: Module> {
    /// `None` when `open` failed. Then every call is answered with an error.
    pub(crate) state: Option<Arc<M::Instance>>,
    host: Host,
    #[cfg(feature = "async")]
    pub(crate) inbox: Option<Arc<Inbox>>,
}

/// What a start gives back. `Later` means the answer comes through `done`.
pub(crate) enum Start {
    Now(Answer),
    #[cfg(feature = "async")]
    Later,
}

/// Makes the instance and returns its pointer. The open answer follows.
///
/// # Safety
/// `raw` is the table of the engine, and `settings` is one list cell. Both live
/// until the engine frees the instance.
pub(crate) unsafe fn open<M: Module>(raw: *const abi::Host, settings: *const Cell<'_>, ticket: u64) -> *mut c_void {
    // SAFETY: promised by the caller.
    let host = unsafe { Host::from_raw(raw) };
    // SAFETY: the same table; the engine gives a `test` that lives with the program.
    unsafe { crate::test::learn(raw) };
    let (state, answer) = open_state::<M>(settings, host);
    let done = Done { ticket, answer };
    #[cfg(feature = "async")]
    let (state, inbox, done) = start_calls::<M>(state, host, done);
    #[cfg(not(feature = "async"))]
    let done = Some(done);
    if let Some(done) = done {
        host.answer(done.ticket, done.answer);
    }
    let instance = Instance::<M> {
        state,
        host,
        #[cfg(feature = "async")]
        inbox,
    };
    Box::into_raw(Box::new(instance)).cast()
}

/// Reads the settings and opens the module. Gives the state, or the error answer.
fn open_state<M: Module>(settings: *const Cell<'_>, host: Host) -> (Option<Arc<M::Instance>>, Answer) {
    // SAFETY: the engine passes a live cell for the duration of the call.
    let opened = unsafe { Args::from_ptr(settings) }
        .and_then(M::Settings::parse)
        .and_then(|parsed| M::open(parsed, &host));
    match opened {
        Ok(state) => (Some(Arc::new(state)), Answer::EMPTY),
        Err(error) => (None, error.into_answer()),
    }
}

/// What `open` leaves behind when some service is async: the state, the inbox, and
/// the open answer if it is still to be sent.
#[cfg(feature = "async")]
type Started<I> = (Option<Arc<I>>, Option<Arc<Inbox>>, Option<Done>);

/// Starts the thread of the instance, when some service is async.
#[cfg(feature = "async")]
fn start_calls<M: Module>(state: Option<Arc<M::Instance>>, host: Host, done: Done) -> Started<M::Instance> {
    let threaded = M::SERVICES.iter().any(|service| service.needs_thread());
    if state.is_none() || !threaded {
        return (state, None, Some(done));
    }
    let ticket = done.ticket;
    let inbox = Arc::new(Inbox::new(M::RUNNING + M::WAITING));
    match spawn::<M>(state.clone(), host, Arc::clone(&inbox), done) {
        Ok(()) => (state, Some(inbox), None),
        // Without a thread no call can be answered, so the instance stays closed.
        Err(_) => {
            let answer = Error::failed("no_thread", "the module could not start its thread").into_answer();
            (None, None, Some(Done { ticket, answer }))
        }
    }
}

impl<M: Module> Instance<M> {
    /// Starts a service. A sync one is answered at once. An async one is queued on
    /// the thread of the instance, and answered through `done`.
    pub(crate) fn start(&self, index: u32, args: *const Cell<'_>, ticket: u64) -> Start {
        #[cfg(not(feature = "async"))]
        let _ = ticket;
        // SAFETY: the engine passes a live list cell for the duration of the call.
        let args = match unsafe { Args::from_ptr(args) } {
            Ok(args) => args,
            Err(error) => return Start::Now(error.into_answer()),
        };
        let Some(service) = M::SERVICES.get(index as usize) else {
            // Also the two numbers of the flows. So a normal call checks nothing for them.
            #[cfg(feature = "async")]
            match index {
                abi::FLOW_NEXT => return self.flow_next(args, ticket),
                abi::FLOW_CLOSE => return self.flow_close(args),
                _ => {}
            }
            let error = Error::refused("unknown_service", "the module has no service with this number");
            return Start::Now(error.into_answer());
        };
        match &service.run {
            Run::Now(run) => Start::Now(self.run_now(*run, args)),
            #[cfg(feature = "async")]
            Run::Later(_) => self.queue(index, args, ticket),
            #[cfg(feature = "async")]
            Run::Flow(_) => Start::Now(self.flow_start(index, service.buffer, args)),
        }
    }

    fn run_now(&self, run: NowFn<M::Instance>, args: Args<'_>) -> Answer {
        match &self.state {
            Some(state) => answer_of(run(&**state, args)),
            None => not_open(),
        }
    }

    #[cfg(feature = "async")]
    fn queue(&self, index: u32, args: Args<'_>, ticket: u64) -> Start {
        let Some(inbox) = &self.inbox else {
            return Start::Now(not_open());
        };
        if !inbox.admit() {
            let error = Error::refused("E_UNAVAILABLE", "too many calls at once, try again later");
            return Start::Now(error.into_answer());
        }
        // The arguments are only borrowed, so they are copied before the call returns.
        let arena = match args.keep() {
            Ok(arena) => arena,
            Err(_) => {
                inbox.release();
                return Start::Now(Error::refused("too_long", "the arguments are too long").into_answer());
            }
        };
        match inbox.push(Cmd::Start(Queued { ticket, index, args: arena })) {
            Ok(()) => Start::Later,
            // The thread has stopped: the call is answered here, once.
            Err(_) => {
                inbox.release();
                Start::Now(Error::cancelled().into_answer())
            }
        }
    }

    /// Nobody waits for `ticket` any more. A hint: its answer still comes.
    pub(crate) fn cancel(&self, ticket: u64) {
        #[cfg(feature = "async")]
        {
            if let Some(inbox) = &self.inbox {
                // After the stop the call has its answer already, so nothing is left to do.
                let _ = inbox.push(Cmd::Cancel(ticket));
            }
        }
        #[cfg(not(feature = "async"))]
        let _ = ticket;
    }

    /// The stop of the app has begun: work that waits for it wakes.
    pub(crate) fn stopping(&self) {
        #[cfg(feature = "async")]
        {
            if let Some(inbox) = &self.inbox {
                // After the close nothing waits for it any more.
                let _ = inbox.push(Cmd::Stopping);
            }
        }
    }

    /// Answers `ticket` when the work that asked for the stop has ended.
    pub(crate) fn stopped(&self, ticket: u64) {
        #[cfg(feature = "async")]
        {
            if let Some(Ok(())) = self.inbox.as_ref().map(|inbox| inbox.push(Cmd::Stopped(ticket))) {
                return;
            }
        }
        self.host.answer(ticket, Answer::EMPTY);
    }

    /// No new calls. The running ones end, and `ticket` is answered last.
    pub(crate) fn close(&self, ticket: u64) {
        #[cfg(feature = "async")]
        {
            if let Some(Ok(())) = self.inbox.as_ref().map(|inbox| inbox.push(Cmd::Close(ticket))) {
                return;
            }
        }
        self.host.answer(ticket, Answer::EMPTY);
    }

    /// Answers of the other modules that this instance asked.
    pub(crate) fn done(&self, items: Vec<Done>) {
        #[cfg(feature = "async")]
        {
            if let Some(inbox) = &self.inbox {
                inbox.push_answers(items);
                return;
            }
        }
        drop(items);
    }
}

pub(crate) fn not_open() -> Answer {
    Error::failed("not_open", "the module did not open; see the log for the reason").into_answer()
}
