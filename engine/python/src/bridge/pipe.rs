//! Carries the items of a stream from the Python thread to the network.
//!
//! Python appends to one buffer. The network takes everything in it at once, so
//! many small items travel together. A full buffer makes the Python side wait.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread::{self, ThreadId};

use bytes::{Bytes, BytesMut};
use http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE, VARY};
use http::{HeaderValue, StatusCode};
use pyo3::prelude::*;
use pyo3::{exceptions::PyRuntimeError, intern};
use tokio::sync::oneshot;
use v2_core::{Broken, Parts, Response};

use super::encode::Encoder;
use super::promise::Promise;
use super::inbox::{Answer, Inbox, Message, Ticket};
use crate::flows;
use crate::host::Asker;

/// The Python side waits when this much is buffered.
pub(crate) const FULL: usize = 64 * 1024;
/// Includes the SSE prefix and both trailing newlines.
pub(crate) const EVENT_MAX: usize = 64 * 1024;
pub(crate) const EVENT_PREFIX: &[u8] = b"data: ";
pub(crate) const EVENT_END: &[u8] = b"\n\n";

#[derive(Default)]
struct State {
    buffer: BytesMut,
    /// The Python side waits for a `Message::Room`.
    waits: bool,
    /// The last poll gave items, and they may not be on the wire yet.
    unsent: bool,
    end: Option<Result<(), Broken>>,
    reader: Option<Waker>,
}

#[derive(Default)]
pub(crate) struct Pipe(Mutex<State>);

impl Pipe {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns whether the writer must wait for room.
    fn push(&self, item: &[u8]) -> bool {
        let mut state = self.lock();
        state.buffer.extend_from_slice(item);
        state.waits = state.buffer.len() >= FULL;
        let (waits, reader) = (state.waits, state.reader.take());
        drop(state);
        if let Some(reader) = reader {
            reader.wake();
        }
        waits
    }

    fn end(&self, result: Result<(), Broken>) {
        let mut state = self.lock();
        state.end = Some(result);
        let reader = state.reader.take();
        drop(state);
        if let Some(reader) = reader {
            reader.wake();
        }
    }

    fn poll(
        &self,
        cx: &mut Context<'_>,
        room: impl FnOnce(),
    ) -> Poll<Option<Result<Bytes, Broken>>> {
        let mut state = self.lock();
        if !state.buffer.is_empty() {
            let part = state.buffer.split().freeze();
            let waits = std::mem::take(&mut state.waits);
            state.unsent = true;
            drop(state);
            if waits {
                room();
            }
            return Poll::Ready(Some(Ok(part)));
        }
        let end = state.end;
        match end {
            Some(Ok(())) => Poll::Ready(None),
            // An error throws away what the connection still holds. One pause
            // first, so the items before it reach the client.
            Some(Err(_)) if std::mem::take(&mut state.unsent) => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Some(Err(broken)) => Poll::Ready(Some(Err(broken))),
            None => {
                state.reader = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// The network side of a stream. Dropping it cancels the Python task.
pub(crate) fn response(
    pipe: Arc<Pipe>,
    events: bool,
    inbox: Arc<Inbox>,
    ticket: Ticket,
) -> Response {
    let (content_type, quiet) = if events {
        ("text/event-stream", ":\n\n")
    } else {
        ("application/x-ndjson", "\n")
    };
    let mut ticket = ticket;
    let id = ticket.id();
    let parts = Parts::new(Bytes::from_static(quiet.as_bytes()), move |cx| {
        let part = pipe.poll(cx, || inbox.push(Message::Room(id)));
        if matches!(part, Poll::Ready(None | Some(Err(_)))) {
            ticket.finish();
        }
        part
    });
    Response::empty(StatusCode::OK)
        .header(CONTENT_TYPE, HeaderValue::from_static(content_type))
        .header(CACHE_CONTROL, HeaderValue::from_static("no-store"))
        .header(VARY, HeaderValue::from_static(ACCEPT.as_str()))
        .parts(parts)
}

/// What a stream handler writes its items to.
#[pyclass(frozen, module = "vector2._engine")]
pub(crate) struct Sink {
    owner: ThreadId,
    encoder: Arc<Encoder>,
    /// The type of one item, when it holds a dataclass.
    promise: Option<Arc<Promise>>,
    event_loop: Py<PyAny>,
    pipe: Arc<Pipe>,
    events: bool,
    /// Gone once the response has started.
    reply: Mutex<Option<oneshot::Sender<Answer>>>,
    /// An asyncio future, while the writer waits for room.
    room: Mutex<Option<Py<PyAny>>>,
}

#[pymethods]
impl Sink {
    /// Whether the items go out as server-sent events.
    #[getter]
    fn events(&self) -> bool {
        self.events
    }

    /// Answers with the flow that the handler returned. The network thread
    /// reads it from here on.
    fn hand(&self, value: &Bound<'_, PyAny>, asker: Option<&Bound<'_, Asker>>) -> PyResult<()> {
        self.check_owner()?;
        let taken = flows::take(value, asker.map(Bound::get), self.promise.as_deref())?;
        if let Some(reply) = self.unopened() {
            let _ = reply.send(Answer::Flow(Box::new(taken), self.events));
        }
        Ok(())
    }

    /// Starts the response, if it has not started. After this a failure can
    /// only break the stream off.
    fn open(&self) -> PyResult<()> {
        self.check_owner()?;
        self.start_response();
        Ok(())
    }

    /// Writes one item. Returns a future to wait for when the client is slow.
    fn send(&self, item: &Bound<'_, PyAny>) -> PyResult<Option<Py<PyAny>>> {
        self.check_owner()?;
        let py = item.py();
        let mut out = Vec::with_capacity(256);
        if self.events {
            out.extend_from_slice(EVENT_PREFIX);
            const MOST: usize = EVENT_MAX - EVENT_END.len();
            match &self.promise {
                Some(promise) => self.encoder.promised::<MOST>(&mut out, item, promise, 0)?,
                None => self.encoder.encode_bounded::<MOST>(&mut out, item)?,
            }
            out.extend_from_slice(EVENT_END);
        } else {
            match &self.promise {
                Some(promise) => self.encoder.promised::<{ usize::MAX }>(&mut out, item, promise, 0)?,
                None => self.encoder.encode_into(&mut out, item)?,
            }
            out.push(b'\n');
        }
        self.start_response();
        let waits = self.pipe.push(&out);
        if !waits {
            return Ok(None);
        }
        let room = self
            .event_loop
            .call_method0(py, intern!(py, "create_future"))?;
        let older = self.room.lock().unwrap().replace(room.clone_ref(py));
        drop(older);
        Ok(Some(room))
    }
}

impl Sink {
    pub(crate) fn new(
        encoder: Arc<Encoder>,
        event_loop: Py<PyAny>,
        events: bool,
        reply: oneshot::Sender<Answer>,
        promise: Option<Arc<Promise>>,
    ) -> Self {
        Self {
            owner: thread::current().id(),
            encoder,
            promise,
            event_loop,
            pipe: Arc::default(),
            events,
            reply: Mutex::new(Some(reply)),
            room: Mutex::default(),
        }
    }

    /// The buffer has been taken.
    pub(crate) fn has_room(&self, py: Python<'_>) -> PyResult<()> {
        let room = self.room.lock().unwrap().take();
        if let Some(room) = room
            && !room.call_method0(py, intern!(py, "done"))?.is_truthy(py)?
        {
            room.call_method1(py, intern!(py, "set_result"), (py.None(),))?;
        }
        Ok(())
    }

    /// The sender for an ordinary answer, when nothing was sent yet.
    pub(crate) fn unopened(&self) -> Option<oneshot::Sender<Answer>> {
        self.reply.lock().unwrap().take()
    }

    pub(crate) fn finish(&self) {
        self.start_response();
        self.pipe.end(Ok(()));
    }

    pub(crate) fn break_off(&self) {
        self.pipe.end(Err(Broken));
    }

    fn check_owner(&self) -> PyResult<()> {
        if self.owner == thread::current().id() {
            Ok(())
        } else {
            Err(PyRuntimeError::new_err(
                "a stream must run on its owning thread",
            ))
        }
    }

    fn start_response(&self) {
        if let Some(reply) = self.unopened() {
            let answer = Answer::Stream(self.pipe.clone(), self.events);
            let _ = reply.send(answer);
        }
    }
}
