//! Carries requests from the network thread to the Python thread.
//!
//! The network thread never takes the GIL. It puts a job here and signals an
//! eventfd that the asyncio loop watches. One signal covers all calls of one turn of
//! the network thread: on a shared CPU each signal can switch threads, which costs
//! more than a small request.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::{Notify, oneshot};
use v2_core::{Access, Call, Data, Error, Identity, RawRequest, Reply, Response, Value};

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
    /// What the caller may do, when the app has roles.
    pub access: Option<Box<Access>>,
    pub path: Vec<Value>,
    pub args: Vec<Value>,
    pub data: Option<Data>,
    /// The request parts, for a handler that asked for them.
    pub request: Option<Box<RawRequest>>,
    /// The address the request came from.
    pub client: Option<Box<std::net::IpAddr>>,
    /// The idempotency key, the current digest of the request and the legacy digest.
    pub key: Option<(Box<str>, Box<str>, Box<str>)>,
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

// A `Job` stays in place: a box would be one more allocation for each request.
#[allow(clippy::large_enum_variant)]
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
        loop {
            self.arrived.notified().await;
            let mut state = self.lock();
            state.busy = std::mem::take(&mut state.turn) > 1;
            let signal = state.len() > 0 && !state.signaled;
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
        key: Option<(Box<str>, Box<str>, Box<str>)>,
    ) -> Option<(u64, oneshot::Receiver<Answer>)> {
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
            caller: call.caller.map(|caller| caller.id as usize),
            identity: call.identity.map(Box::new),
            access: call.access.map(Box::new),
            path: call.path,
            args: call.args,
            data: call.data,
            request: call.request,
            client: call.client,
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
        if first {
            self.arrived.notify_one();
        }
        if now {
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

/// The operation behind a Python route.
pub(crate) fn operation(
    inbox: Arc<Inbox>,
    handler: usize,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |mut call, body| {
        let key = call.key.take().map(|keyed| {
            let digests = v2_core::digest::request_digests(&keyed.request, &body);
            (keyed.key, digests.current, digests.legacy)
        });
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::os::fd::BorrowedFd;

    use http::{HeaderMap, Method, StatusCode};
    use rustix::event::{PollFd, PollFlags, poll};
    use v2_core::{App, Head, Route, Service};

    use super::*;

    /// How often the event was signaled since the last read.
    fn signals(inbox: &Inbox) -> u64 {
        // SAFETY: `inbox` keeps the descriptor open during the borrow.
        let event = unsafe { BorrowedFd::borrow_raw(inbox.fd()) };
        let mut count = [0; 8];
        rustix::io::read(event, &mut count).map_or(0, |_| u64::from_ne_bytes(count))
    }

    fn app(inbox: &Arc<Inbox>) -> App {
        let route = Route::new(Method::GET, "/", operation(inbox.clone(), 0));
        App::new(vec![route]).unwrap()
    }

    fn call(app: &App) -> Reply {
        let head = Head {
            method: &Method::GET,
            path: "/",
            query: "",
            headers: &HeaderMap::new(),
            peer: None,
        };
        let call = app.admit(&head).map_err(|refusal| refusal.status).unwrap();
        app.run(call, Bytes::new())
    }

    #[tokio::test]
    async fn calls_of_one_turn_need_one_signal_and_all_get_their_answer() {
        let inbox = Inbox::new(8).unwrap();
        let app = app(&inbox);
        tokio::spawn(inbox.clone().announce());
        // The first one does not wait. The others share a signal, also when Python
        // has answered the first one already.
        let first = call(&app);
        assert_eq!(signals(&inbox), 1);
        let mut messages = inbox.take(2);
        let replies = [first, call(&app), call(&app), call(&app)];
        assert_eq!(signals(&inbox), 0);
        tokio::task::yield_now().await;
        assert_eq!(signals(&inbox), 1);

        // The second part of a batch gets a signal of its own.
        messages.extend(inbox.take(2));
        assert_eq!(signals(&inbox), 1);
        messages.extend(inbox.take(2));
        assert_eq!(signals(&inbox), 0);
        assert_eq!(messages.len(), 4);

        for message in messages {
            let Message::Call(job) = message else {
                panic!("not a call")
            };
            let answer = Answer::Full(Response::empty(StatusCode::OK));
            assert!(job.reply.send(answer).is_ok());
        }
        for reply in replies {
            let Reply::Later(answer) = reply else {
                panic!("answered too early")
            };
            assert_eq!(answer.await.status, StatusCode::OK);
        }

        // After a busy turn the first call waits for the others too.
        let late = call(&app);
        assert_eq!(signals(&inbox), 0);
        tokio::task::yield_now().await;
        assert_eq!(signals(&inbox), 1);
        inbox.take(2);
        drop(late);
        assert_eq!(signals(&inbox), 1);
        inbox.take(2);

        // A control message does not wait for the next turn.
        inbox.push(Message::Stopped(0));
        assert_eq!(signals(&inbox), 1);
    }

    #[tokio::test]
    async fn a_cancelled_call_leaves_the_next_one_its_signal() {
        let inbox = Inbox::new(8).unwrap();
        let app = app(&inbox);
        tokio::spawn(inbox.clone().announce());
        // Later calls of the same turn are not signaled at once.
        let open = call(&app);
        assert_eq!(inbox.take(8).len(), 1);
        // The client leaves before the turn ends, then a new one comes.
        drop(call(&app));
        let next = call(&app);
        tokio::task::yield_now().await;
        assert_eq!(signals(&inbox), 1);
        assert_eq!(inbox.take(8).len(), 1);
        // The client leaves and nobody follows: no signal, and the next still gets one.
        drop(call(&app));
        tokio::task::yield_now().await;
        assert_eq!(signals(&inbox), 0);
        let last = call(&app);
        tokio::task::yield_now().await;
        assert_eq!(signals(&inbox), 1);
        drop((open, next, last));
    }

    /// Python is a thread that sleeps until the event, as the asyncio loop does.
    /// A lost signal leaves a call without an answer and ends in the time limit.
    #[tokio::test]
    async fn no_signal_is_lost_under_load_with_cancelled_calls() {
        const CLIENTS: usize = 40;
        const CALLS: usize = 500;
        let inbox = Inbox::new(CLIENTS * 2).unwrap();
        let app = Arc::new(app(&inbox));
        tokio::spawn(inbox.clone().announce());
        let python = std::thread::spawn({
            let inbox = inbox.clone();
            move || {
                loop {
                    // SAFETY: `inbox` keeps the descriptor open during the borrow.
                    let event = unsafe { BorrowedFd::borrow_raw(inbox.fd()) };
                    let mut wait = [PollFd::new(&event, PollFlags::IN)];
                    let _ = poll(&mut wait, None);
                    for message in inbox.take(3) {
                        match message {
                            Message::Call(job) => {
                                let answer = Answer::Full(Response::empty(StatusCode::OK));
                                let _ = job.reply.send(answer);
                            }
                            Message::Stopped(_) => return,
                            _ => {}
                        }
                    }
                }
            }
        });
        let clients: Vec<_> = (0..CLIENTS)
            .map(|client| {
                let app = app.clone();
                tokio::spawn(async move {
                    for n in 0..CALLS {
                        let Reply::Later(answer) = call(&app) else {
                            panic!("answered too early")
                        };
                        if (n + client) % 7 == 0 {
                            drop(answer);
                            tokio::task::yield_now().await;
                        } else {
                            assert_eq!(answer.await.status, StatusCode::OK);
                        }
                    }
                })
            })
            .collect();
        let all = async {
            for client in clients {
                client.await.unwrap();
            }
        };
        let limit = std::time::Duration::from_secs(60);
        let done = tokio::time::timeout(limit, all).await;
        inbox.push(Message::Stopped(0));
        python.join().unwrap();
        assert!(done.is_ok(), "a call never got its answer");
    }
}
