//! Carries requests from the network thread to the Python thread.
//!
//! The network thread never takes the GIL. It puts a job here and signals an
//! eventfd that the asyncio loop watches.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::oneshot;
use v2_core::{Call, Data, Error, Identity, RawRequest, Reply, Response, Value};

use crate::pipe::{self, Pipe};
use crate::pulse::Trace;
use crate::wake::{Fd, Wake};

/// One request for a Python handler.
pub(crate) struct Job {
    pub id: u64,
    pub handler: usize,
    /// Index into the server's caller list.
    pub caller: Option<usize>,
    pub identity: Option<Box<Identity>>,
    pub path: Vec<Value>,
    pub args: Vec<Value>,
    pub data: Option<Data>,
    /// The request parts, for a handler that asked for them.
    pub request: Option<Box<RawRequest>>,
    /// The idempotency key and the digest of the request.
    pub key: Option<(Box<str>, Box<str>)>,
    /// Server-sent events, when the handler streams.
    pub events: bool,
    pub essential: bool,
    pub trace: Option<Trace>,
    /// When it was queued.
    pub since: Instant,
    pub reply: oneshot::Sender<Answer>,
}

pub(crate) enum Answer {
    Full(Response),
    /// The items, and whether to send them as events.
    Stream(Arc<Pipe>, bool),
    /// A listener of a `Fanout`: its queue, and whether to send events.
    Fanout(crate::fanout::Lease, bool),
    /// A raw body: the head of the response, then the bytes of the pipe.
    Raw(Arc<Pipe>, Response),
}

pub(crate) enum Message {
    Call(Job),
    /// The client left or the deadline passed.
    Cancel(u64),
    /// A stream that was full can go on.
    Room(u64),
    /// The server has ended. Holds the number of requests cut off.
    Stopped(usize),
    /// A route that runs without Python failed: its handler and the reason.
    Failed(usize, String),
    /// A row route without Python wrote its table: Python clears what it
    /// keeps of it, with the `call` of the handler.
    Changed(usize),
}

#[derive(Default)]
struct State {
    /// Calls to essential routes. They go first.
    essential: VecDeque<Job>,
    queue: VecDeque<Message>,
    next_id: u64,
}

pub(crate) struct Inbox {
    state: Mutex<State>,
    capacity: usize,
    event: Wake,
}

impl State {
    fn len(&self) -> usize {
        self.essential.len() + self.queue.len()
    }
}

impl Inbox {
    pub(crate) fn new(capacity: usize) -> std::io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            state: Mutex::default(),
            capacity,
            event: Wake::new()?,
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

    /// Adds a message. Only the first one after an empty queue costs a signal.
    pub(crate) fn push(&self, message: Message) {
        let mut state = self.lock();
        let wake = state.len() == 0;
        state.queue.push_back(message);
        drop(state);
        if wake {
            self.signal();
        }
    }

    /// Queues a call, or returns `None` when the queue is full.
    fn call(
        &self,
        handler: usize,
        call: Call,
        key: Option<(Box<str>, Box<str>)>,
    ) -> Option<(u64, oneshot::Receiver<Answer>)> {
        let (reply, answer) = oneshot::channel();
        let mut state = self.lock();
        if state.len() >= self.capacity {
            return None;
        }
        let id = state.next_id;
        state.next_id += 1;
        let wake = state.len() == 0;
        let job = Job {
            id,
            handler,
            caller: call.caller.map(|caller| caller.id as usize),
            identity: call.identity.map(Box::new),
            path: call.path,
            args: call.args,
            data: call.data,
            request: call.request,
            key,
            events: call.events,
            essential: call.essential,
            trace: call.trace.map(|trace| Trace::new(trace, call.endpoint)),
            since: Instant::now(),
            reply,
        };
        if job.essential {
            state.essential.push_back(job);
        } else {
            state.queue.push_back(Message::Call(job));
        }
        drop(state);
        if wake {
            self.signal();
        }
        Some((id, answer))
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

    /// Takes up to `max` messages. Signals again when some are left, so other
    /// asyncio work gets a turn in between.
    pub(crate) fn take(&self, max: usize) -> Vec<Message> {
        self.event.clear();
        let mut state = self.lock();
        let first = state.essential.len().min(max);
        let mut messages: Vec<_> = state.essential.drain(..first).map(Message::Call).collect();
        let n = state.queue.len().min(max - first);
        messages.extend(state.queue.drain(..n));
        let more = state.len() > 0;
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

/// SHA-256 of the request, in hex. A key that comes again must come with the
/// same request.
fn digest(request: &str, body: &[u8]) -> Box<str> {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    context.update(request.as_bytes());
    context.update(b"\n");
    context.update(body);
    let sum = context.finish();
    sum.as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
        .into()
}

/// The operation behind a Python route.
pub(crate) fn operation(
    inbox: Arc<Inbox>,
    handler: usize,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |mut call, body| {
        let key = call
            .key
            .take()
            .map(|keyed| (keyed.key, digest(&keyed.request, &body)));
        let Some((id, answer)) = inbox.call(handler, call, key) else {
            return Reply::Now(Error::Busy.into());
        };
        let mut ticket = Ticket {
            inbox: inbox.clone(),
            id,
            answered: false,
        };
        let inbox = inbox.clone();
        Reply::Later(Box::pin(async move {
            let answer = answer.await;
            if let Ok(Answer::Stream(pipe, events)) = answer {
                return pipe::response(pipe, events, inbox, ticket);
            }
            if let Ok(Answer::Fanout(lease, events)) = answer {
                return crate::fanout::response(lease, events, ticket);
            }
            if let Ok(Answer::Raw(pipe, head)) = answer {
                return pipe::raw_response(pipe, head, inbox, ticket);
            }
            ticket.finish();
            match answer {
                Ok(Answer::Full(response)) => response,
                // The Python side is gone, for example after its loop has closed.
                _ => Error::Internal.into(),
            }
        }))
    }
}
