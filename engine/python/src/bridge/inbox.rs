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
use v2_core::pulse::Trace;
use v2_core::{Error, Response};
use v2_runtime::{Call, Languages, Reply, SessionLink, RawRequest};
use v2_schema::{Data, Value};
use v2_security::Verified;

use super::pipe::{self, Pipe};
use super::wake::{Fd, Wake};
use super::work_queue::WorkJob;
use crate::flows::{self, Taken};
use crate::host::{DownloadOut, FileAsk, FileOut, Filled, Sent, refusal, verified};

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
    /// What Pulse records of the request; None without Pulse.
    pub trace: Option<Arc<Trace>>,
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
            trace: call.trace,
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

impl Inbox {
    /// Asks Python for the answer to a request that the engine refused. A full
    /// queue sends the refusal as it is.
    pub(crate) fn refused(&self, handler: usize, who: Option<Verified>, response: Response) -> Reply {
        if self.lock().len() >= self.capacity {
            return Reply::Now(response);
        }
        let (reply, answer) = oneshot::channel();
        self.push(Message::Refused(Box::new(Refusal { handler, who, response, reply })));
        Reply::Later(Box::pin(async move {
            match answer.await {
                Ok(Answer::Full(response)) => response,
                _ => Error::Internal.into(),
            }
        }))
    }
}

/// The operation behind a Python route.
pub(crate) fn operation(
    inbox: Arc<Inbox>,
    handler: usize,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    localized_operation(inbox, handler, None)
}

/// The operation behind a Python route that may take its language.
pub(crate) fn localized_operation(
    inbox: Arc<Inbox>,
    handler: usize,
    languages: Option<Arc<Languages>>,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |call, body| submit(&inbox, handler, languages.as_ref(), call, body, None, None)
}

/// The operation behind a `@raw` route: the handler gets the request as it came.
pub(crate) fn raw_operation(
    inbox: Arc<Inbox>,
    handler: usize,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |mut call, body| {
        let request = call.request.take();
        submit(&inbox, handler, None, call, body, None, request)
    }
}

/// Puts a checked request into the queue for Python, and waits for its answer.
pub(crate) fn submit(
    inbox: &Arc<Inbox>,
    handler: usize,
    languages: Option<&Arc<Languages>>,
    call: Call,
    body: Bytes,
    form: Option<Box<Filled>>,
    raw: Option<Box<RawRequest>>,
) -> Reply {
    let once = call.key.as_ref().map(|key| Sent::of(key, &body));
    let spoken = languages.map(|languages| {
        let language = call.request.as_deref().map_or(0, |request| languages.chosen(&request.headers));
        (languages.clone(), language)
    });
    let tag = spoken.as_ref().map(|(languages, language)| languages.tag(*language));
    // Only a route with a File asks for its headers.
    let file_ask = call.request.as_deref().and_then(FileAsk::of);
    let Some((id, answer)) = inbox.call(handler, call, once, tag, form, raw) else {
        return Reply::Now(Error::Busy.into());
    };
    let mut ticket = Ticket {
        inbox: inbox.clone(),
        id,
        answered: false,
    };
    let inbox = inbox.clone();
    Reply::Later(Box::pin(async move {
        let mut response = match answer.await {
            Ok(Answer::Stream(pipe, events)) => pipe::response(pipe, events, inbox, ticket),
            Ok(Answer::Flow(mut flow, events)) => {
                if let Some(error) = flow.refused().await {
                    ticket.finish();
                    refusal(&error)
                } else {
                    flows::response(*flow, events, ticket)
                }
            }
            Ok(Answer::Full(response)) => {
                ticket.finish();
                response
            }
            Ok(Answer::File(file)) => {
                ticket.finish();
                file.serve(file_ask.unwrap_or_default()).await
            }
            Ok(Answer::Download(file)) => {
                ticket.finish();
                file.serve(file_ask.unwrap_or_default()).await
            }
            // The Python side is gone, for example after its loop has closed.
            _ => {
                ticket.finish();
                Error::Internal.into()
            }
        };
        if let Some((languages, language)) = spoken {
            languages.label(language, &mut response);
        }
        response
    }))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::os::fd::BorrowedFd;

    use http::{HeaderMap, Method, StatusCode};
    use rustix::event::{PollFd, PollFlags, poll};
    use v2_runtime::{App, Head, Route, Service};

    use super::*;
    use crate::bridge::work_queue::WorkReply;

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

    fn job() -> WorkJob {
        WorkJob {
            id: 0,
            work: 0,
            who: None,
            input: Data::Object(Vec::new()),
            seconds: 1,
            name: None,
            reply: WorkReply::empty(),
        }
    }

    #[tokio::test]
    async fn work_takes_no_place_of_a_request_and_cannot_starve() {
        let inbox = Inbox::new(2).unwrap();
        let app = app(&inbox);
        for _ in 0..3 {
            assert!(inbox.push_work(job()).is_ok());
        }
        assert_eq!(signals(&inbox), 1);
        // Work does not fill the queue of requests.
        let replies = [call(&app), call(&app)];
        assert_eq!(inbox.queue_depth(), 2);
        let batch = inbox.take(2);
        let work = |m: &Message| matches!(m, Message::Work(_));
        assert_eq!(batch.iter().filter(|m| work(m)).count(), 1, "one goes each turn");
        assert_eq!(batch.len(), 3);
        assert!(inbox.take(8).iter().all(work));
        drop(replies);
    }

    #[tokio::test]
    async fn a_cancelled_run_leaves_the_queue_and_a_stop_takes_no_new_one() {
        let inbox = Inbox::new(2).unwrap();
        let first = inbox.push_work(job()).ok().unwrap();
        inbox.cancel_work(first);
        assert!(inbox.take(8).is_empty());
        // One that is gone already is told to Python.
        inbox.cancel_work(first);
        assert!(matches!(inbox.take(8)[..], [Message::CancelWork(id)] if id == first));
        assert!(inbox.push_work(job()).is_ok());
        assert_eq!(inbox.close_work(true).len(), 1);
        assert!(inbox.push_work(job()).is_err());
        assert!(inbox.take(8).is_empty());
        // Only a second stop that cuts off says so.
        inbox.close_work(false);
        assert!(inbox.take(8).is_empty());
        inbox.close_work(true);
        assert!(matches!(inbox.take(8)[..], [Message::CancelAllWork]));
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
