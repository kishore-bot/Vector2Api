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
use pyo3::pybacked::PyBackedBytes;
use pyo3::{exceptions::PyRuntimeError, intern};
use tokio::sync::oneshot;
use v2_core::pulse::SpanKind;
use v2_core::{Broken, Parts, Response};

use crate::encode::Encoder;
use crate::inbox::{Answer, Inbox, Message, Ticket};
use crate::pulse::Trace;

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
            drop(state);
            if waits {
                room();
            }
            return Poll::Ready(Some(Ok(part)));
        }
        match state.end {
            Some(Ok(())) => Poll::Ready(None),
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

/// The response of a raw body, sent with its first chunk: the status and headers
/// that the `Reply` set, and the body bytes as they come.
pub(crate) fn raw_response(
    pipe: Arc<Pipe>,
    head: Response,
    inbox: Arc<Inbox>,
    ticket: Ticket,
) -> Response {
    let mut ticket = ticket;
    let id = ticket.id();
    // No quiet part: a heartbeat would be body bytes the client did not ask for.
    let parts = Parts::new(Bytes::new(), move |cx| {
        let part = pipe.poll(cx, || inbox.push(Message::Room(id)));
        if matches!(part, Poll::Ready(None | Some(Err(_)))) {
            ticket.finish();
        }
        part
    });
    head.parts(parts)
}

/// What a stream handler writes its items to.
#[pyclass(module = "vector2._native")]
pub(crate) struct Sink {
    owner: ThreadId,
    encoder: Arc<Encoder>,
    event_loop: Py<PyAny>,
    pipe: Arc<Pipe>,
    events: bool,
    trace: Option<Trace>,
    /// Gone once the response has started.
    reply: Mutex<Option<oneshot::Sender<Answer>>>,
    /// An asyncio future, while the writer waits for room.
    room: Mutex<Option<Py<PyAny>>>,
    /// Set for a raw body: items are bytes, and `head` starts the response.
    raw: bool,
    head: Mutex<Option<Response>>,
}

#[pymethods]
impl Sink {
    /// Whether the items go out as server-sent events.
    #[getter]
    fn events(&self) -> bool {
        self.events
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
        let waits = if self.raw {
            // The bytes go into the pipe as they are; the pipe copies them once.
            let data: PyBackedBytes = item.extract()?;
            self.start_response();
            self.pipe.push(&data)
        } else {
            let mut out = Vec::with_capacity(256);
            {
                let _span = self
                    .trace
                    .as_ref()
                    .map(|trace| trace.step(SpanKind::Serialization));
                if self.events {
                    out.extend_from_slice(EVENT_PREFIX);
                    self.encoder
                        .encode_bounded::<{ EVENT_MAX - EVENT_END.len() }>(&mut out, item)?;
                    out.extend_from_slice(EVENT_END);
                } else {
                    self.encoder.encode_into(&mut out, item)?;
                    out.push(b'\n');
                }
            }
            self.start_response();
            self.pipe.push(&out)
        };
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
        trace: Option<Trace>,
    ) -> Self {
        Self {
            owner: thread::current().id(),
            encoder,
            event_loop,
            pipe: Arc::default(),
            events,
            trace,
            reply: Mutex::new(Some(reply)),
            room: Mutex::default(),
            raw: false,
            head: Mutex::default(),
        }
    }

    /// A sink for a raw body. Its items are bytes, and `head` is the response
    /// that goes out with the first item, or at the end when there are none.
    /// Until then a failure is an ordinary answer, as for any stream.
    pub(crate) fn raw(mut self, head: Response) -> Self {
        self.raw = true;
        self.events = false;
        self.head = Mutex::new(Some(head));
        self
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

    /// Answers with `answer` if nothing was answered yet. False when the stream
    /// already started, so the caller can say so.
    pub(crate) fn attach(&self, answer: Answer) -> bool {
        match self.unopened() {
            Some(reply) => {
                let _ = reply.send(answer);
                true
            }
            None => false,
        }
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
            let answer = match self.head.lock().unwrap().take() {
                Some(head) => Answer::Raw(self.pipe.clone(), head),
                None => Answer::Stream(self.pipe.clone(), self.events),
            };
            let _ = reply.send(answer);
        }
    }
}
