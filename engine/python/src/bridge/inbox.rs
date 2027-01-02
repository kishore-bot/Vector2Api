//! Carries requests from the network thread to the Python thread.
//!
//! The network thread never takes the GIL. It puts a job here and signals an
//! eventfd that the asyncio loop watches. One signal covers all calls of one turn of
//! the network thread: on a shared CPU each signal can switch threads, which costs
//! more than a small request.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use tokio::sync::{Notify, oneshot};
use v2_core::pulse::Trace;
use v2_core::Response;
use v2_core::request_id::RequestId;
use v2_runtime::{Jar, Call, SessionLink, RawRequest, Way};
use v2_schema::{Data, Value};
use v2_security::Verified;

use super::pipe::Pipe;
use super::wake::{Fd, Wake};
use super::work_queue::WorkJob;
use crate::flows::Taken;
use crate::host::{DownloadOut, FileOut, Filled, Sent, verified};

mod submit;
#[cfg(all(test, target_os = "linux"))]
mod tests;

pub(crate) use submit::{localized_operation, operation, raw_operation, submit};

/// One request for a Python handler.
pub(crate) struct Job {
    pub id: u64,
    pub handler: usize,
    /// The verified caller, as it counts for this request.
    pub who: Option<Verified>,
    pub path: Vec<Value>,
    pub args: Vec<Data>,
    pub data: Option<Data>,
    /// The address the request came from.
    pub client: Option<Box<std::net::IpAddr>>,
    /// Server-sent events, when the handler streams.
    pub events: bool,
    pub last_event_id: Option<Box<str>>,
    pub language: Option<Arc<str>>,
    pub essential: bool,
    /// Set for a session: the handler talks through it.
    pub session: Option<Arc<SessionLink>>,
    /// The `Idempotency-Key` of a route with `once=True`.
    pub once: Option<Box<Sent>>,
    /// The checked form of a route that takes one.
    pub form: Option<Box<Filled>>,
    /// The request of a `@raw` route, as it came.
    pub raw: Option<Box<RawRequest>>,
    /// How many module calls lead to it.
    pub depth: u8,
    /// Set for a module call: the end of the request that asked.
    pub until: Option<Instant>,
    /// The session cookies of a route that takes them.
    pub jar: Option<Arc<Jar>>,
    /// What Pulse records of the request; None without Pulse.
    pub trace: Option<Arc<Trace>>,
    /// In dev, for a caller who asks what its request passed.
    pub way: Option<Arc<Way>>,
    /// The id of its log lines, shared with the side that sends the answer.
    pub request: Arc<RequestId>,
    /// When it was queued.
    pub since: Instant,
    pub reply: oneshot::Sender<Answer>,
}

pub(crate) enum Answer {
    Full(Response),
    /// The items, and whether to send them as events.
    Stream(Arc<Pipe>, bool),
    /// A flow that the network thread reads itself, and whether as events.
    Flow(Box<Taken>, bool),
    /// A file that the network side opens and sends.
    File(Box<FileOut>),
    /// A file of `Storage` that the network side asks the module for.
    Download(Box<DownloadOut>),
}

// A `Job` stays in place: a box would be one more allocation for each request.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Message {
    Call(Job),
    /// The client left or the deadline passed.
    Cancel(u64),
    /// A stream that was full can go on, or a session has a message or room.
    Room(u64),
    /// The server has ended. Holds the number of requests cut off.
    Stopped(usize),
    Work(WorkJob),
    /// The module no longer waits for this run.
    CancelWork(u64),
    /// The app stops and the runs that are left are cut off.
    CancelAllWork,
    /// A request the engine refused, for an `@on_error(Invalid)` method.
    Refused(Box<Refusal>),
}

pub(crate) struct Refusal {
    pub handler: usize,
    pub who: Option<Verified>,
    /// What is sent when no method makes another answer.
    pub response: Response,
    pub reply: oneshot::Sender<Answer>,
    pub request: Arc<RequestId>,
}

#[derive(Default)]
struct State {
    /// Calls to essential routes. They go first.
    essential: VecDeque<Job>,
    queue: VecDeque<Message>,
    /// Runs of marked methods. Not counted in the limit of requests: the seats
    /// of work limit them.
    work: VecDeque<WorkJob>,
    next_work: u64,
    /// The app stops: no new work. Set at the first stop.
    closed: Option<Instant>,
    next_id: u64,
    /// The event was signaled and not taken yet.
    signaled: bool,
    /// Calls since `announce` ran, so in this turn of the network thread.
    turn: usize,
    /// The turn before had more than one call.
    busy: bool,
}

pub(crate) struct Inbox {
    state: Mutex<State>,
    capacity: usize,
    event: Wake,
    /// The first call of a turn arrived. `announce` ends the turn.
    arrived: Notify,
}

impl State {
    fn len(&self) -> usize {
        self.essential.len() + self.queue.len()
    }

    /// Something waits for Python.
    fn waits(&self) -> bool {
        self.len() > 0 || !self.work.is_empty()
    }
}

impl Inbox {
    pub(crate) fn new(capacity: usize) -> std::io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            state: Mutex::default(),
            capacity,
            event: Wake::new()?,
            arrived: Notify::new(),
        }))
    }

    pub(crate) fn fd(&self) -> Fd {
        self.event.fd()
    }

    /// Requests waiting to reach Python, excluding control messages.
    pub(crate) fn queue_depth(&self) -> usize {
        let state = self.lock();
        state.essential.len()
            + state
                .queue
                .iter()
                .filter(|message| matches!(message, Message::Call(_)))
                .count()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn signal(&self) {
        // Fails only when the counter is full, and then a signal is pending.
        self.event.signal();
    }

    /// Adds a message. Only the first one costs a signal.
    pub(crate) fn push(&self, message: Message) {
        let mut state = self.lock();
        state.queue.push_back(message);
        let signaled = std::mem::replace(&mut state.signaled, true);
        drop(state);
        if !signaled {
            self.signal();
        }
    }

    /// Ends a turn and signals its calls. Runs as a task of the network thread, so it
    /// comes after the connections that were ready together.
    pub(crate) async fn announce(self: Arc<Self>) {
        // A turn that an earlier runtime left open is ended at once.
        self.arrived.notify_one();
        loop {
            self.arrived.notified().await;
            let mut state = self.lock();
            state.busy = std::mem::take(&mut state.turn) > 1;
            let signal = state.waits() && !state.signaled;
            state.signaled |= signal;
            drop(state);
            if signal {
                self.signal();
            }
        }
    }

    /// Queues a call, or returns `None` when the queue is full.
    fn call(
        &self,
        handler: usize,
        call: Call,
        once: Option<Box<Sent>>,
        language: Option<Arc<str>>,
        form: Option<Box<Filled>>,
        raw: Option<Box<RawRequest>>,
    ) -> Option<(u64, oneshot::Receiver<Answer>, Arc<RequestId>)> {
        let request = Arc::new(RequestId::new(call.trace.clone()));
        let (reply, answer) = oneshot::channel();
        let mut state = self.lock();
        if state.len() >= self.capacity {
            return None;
        }
        let id = state.next_id;
        state.next_id += 1;
        let first = state.turn == 0;
        state.turn += 1;
        // A lone client does not wait for the end of the turn.
        let now = first && !state.busy && !state.signaled;
        state.signaled |= now;
        let job = Job {
            id,
            handler,
            who: verified(call.identity, call.access),
            path: call.path,
            args: call.args,
            data: call.data,
            client: call.client,
            events: call.events,
            last_event_id: call.last_event_id,
            language,
            essential: call.essential,
            session: call.session,
            once,
            form,
            raw,
            depth: call.depth,
            until: call.until,
            jar: call.jar,
            trace: call.trace,
            way: call.way,
            request: request.clone(),
            since: Instant::now(),
            reply,
        };
        if job.essential {
            state.essential.push_back(job);
        } else {
            state.queue.push_back(Message::Call(job));
        }
        drop(state);
        if first {
            self.arrived.notify_one();
        }
        if now {
            self.signal();
        }
        Some((id, answer, request))
    }

    /// A call that has not started is removed, so its handler never runs.
    fn cancel(&self, id: u64) {
        let mut state = self.lock();
        if let Some(at) = state.essential.iter().position(|job| job.id == id) {
            state.essential.remove(at);
            return;
        }
        let waiting = state
            .queue
            .iter()
            .position(|m| matches!(m, Message::Call(job) if job.id == id));
        if let Some(at) = waiting {
            state.queue.remove(at);
            return;
        }
        drop(state);
        self.push(Message::Cancel(id));
    }

    /// Queues a run of work, or gives it back when the app stops.
    #[allow(clippy::result_large_err)] // The job itself comes back, only at a stop.
    pub(crate) fn push_work(&self, mut job: WorkJob) -> Result<u64, WorkJob> {
        let mut state = self.lock();
        if state.closed.is_some() {
            return Err(job);
        }
        let id = state.next_work;
        state.next_work += 1;
        job.id = id;
        state.work.push_back(job);
        let signaled = std::mem::replace(&mut state.signaled, true);
        drop(state);
        if !signaled {
            self.signal();
        }
        Ok(id)
    }

    /// The module cancels a run. One that has not started is removed here.
    pub(crate) fn cancel_work(&self, id: u64) {
        let mut state = self.lock();
        let at = state.work.iter().position(|job| job.id == id);
        let queued = at.and_then(|at| state.work.remove(at));
        drop(state);
        match queued {
            // Dropping it answers, outside the lock.
            Some(job) => drop(job),
            None => self.push(Message::CancelWork(id)),
        }
    }

    /// No new work from now on. Gives the runs that never started, to be dropped by
    /// the caller. A second call with `cut` cuts off what runs.
    pub(crate) fn close_work(&self, cut: bool) -> Vec<WorkJob> {
        let mut state = self.lock();
        let again = state.closed.is_some();
        state.closed.get_or_insert_with(Instant::now);
        let queued = state.work.drain(..).collect();
        drop(state);
        if again && cut {
            self.push(Message::CancelAllWork);
        }
        queued
    }

    /// Since when no new work is taken.
    pub(crate) fn work_closed(&self) -> Option<Instant> {
        self.lock().closed
    }

    /// Takes up to `max` messages. Signals again when some are left, so other
    /// asyncio work gets a turn in between.
    pub(crate) fn take(&self, max: usize) -> Vec<Message> {
        self.event.clear();
        let mut state = self.lock();
        let first = state.essential.len().min(max);
        let mut messages: Vec<_> = state.essential.drain(..first).map(Message::Call).collect();
        let n = state.queue.len().min(max - first);
        messages.extend(state.queue.drain(..n));
        // Requests come first and keep their places. Work fills what is left of the
        // batch, and at least one run goes each turn, so it cannot starve.
        let room = max.saturating_sub(messages.len()).max(1).min(state.work.len());
        messages.extend(state.work.drain(..room).map(Message::Work));
        let more = state.waits();
        state.signaled = more;
        drop(state);
        if more {
            self.signal();
        }
        messages
    }
}

/// Cancels the Python task when the network side drops the request.
pub(crate) struct Ticket {
    inbox: Arc<Inbox>,
    id: u64,
    answered: bool,
}

impl Ticket {
    /// A method, so an async block takes the whole ticket and not only the flag.
    pub(crate) fn finish(&mut self) {
        self.answered = true;
    }

    pub(crate) fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if !self.answered {
            self.inbox.cancel(self.id);
        }
    }
}
