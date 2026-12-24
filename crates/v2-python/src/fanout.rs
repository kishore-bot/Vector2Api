//! Fan-out of one flow of items to many `@stream` listeners.
//!
//! An item is encoded to JSON once, framed once for NDJSON and once for SSE, and
//! every listener queues the same `Bytes` (a reference count, not a copy). Python
//! does not run per listener. Each listener has its own bounded queue and its
//! own overflow rule. Nothing here waits on the GIL or on the network.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use bytes::{Bytes, BytesMut};
use http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE, VARY};
use http::{HeaderValue, StatusCode};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use v2_core::{Broken, Parts, Response};

use crate::encode::Encoder;
use crate::inbox::{Answer, Ticket};
use crate::pipe::{EVENT_END, EVENT_MAX, EVENT_PREFIX, FULL, Sink};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Overflow {
    /// Keep the newest items. A slow listener skips ahead.
    DropOldest,
    /// Keep the oldest items. New ones are lost for that listener.
    DropNewest,
}

/// One item, framed for both formats. Built once per emit.
pub(crate) struct Frame {
    ndjson: Bytes,
    sse: Bytes,
}

impl Frame {
    /// `json` is one JSON value. SSE must fit in one event (`EVENT_MAX`).
    fn new(json: Vec<u8>) -> PyResult<Self> {
        let sse_len = EVENT_PREFIX.len() + json.len() + EVENT_END.len();
        if sse_len > EVENT_MAX {
            return Err(PyValueError::new_err(format!(
                "an item of {} bytes is too big for one server-sent event ({EVENT_MAX} bytes)",
                json.len()
            )));
        }
        let mut sse = Vec::with_capacity(sse_len);
        sse.extend_from_slice(EVENT_PREFIX);
        sse.extend_from_slice(&json);
        sse.extend_from_slice(EVENT_END);
        let mut ndjson = json;
        ndjson.push(b'\n');
        Ok(Self {
            ndjson: Bytes::from(ndjson),
            sse: Bytes::from(sse),
        })
    }

    fn for_listener(&self, events: bool) -> Bytes {
        if events {
            self.sse.clone()
        } else {
            self.ndjson.clone()
        }
    }
}

#[derive(Default)]
struct ListenerState {
    queue: VecDeque<Bytes>,
    capacity: usize,
    overflow: Option<Overflow>,
    missed: u64,
    /// The client left, or the listener was closed.
    gone: bool,
    end: Option<Result<(), Broken>>,
    reader: Option<Waker>,
}

/// One listener: a bounded queue that the response reads.
pub(crate) struct Listener {
    events: bool,
    state: Mutex<ListenerState>,
}

impl Listener {
    fn new(events: bool, capacity: usize, overflow: Overflow) -> Self {
        Self {
            events,
            state: Mutex::new(ListenerState {
                capacity,
                overflow: Some(overflow),
                ..ListenerState::default()
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ListenerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn offer(&self, frame: &Frame) {
        let item = frame.for_listener(self.events);
        let mut state = self.lock();
        if state.gone || state.end.is_some() {
            return;
        }
        if state.queue.len() >= state.capacity {
            state.missed += 1;
            match state.overflow {
                Some(Overflow::DropNewest) => return,
                _ => {
                    state.queue.pop_front();
                }
            }
        }
        state.queue.push_back(item);
        let reader = state.reader.take();
        drop(state);
        if let Some(reader) = reader {
            reader.wake();
        }
    }

    fn end(&self, result: Result<(), Broken>) {
        let mut state = self.lock();
        if state.end.is_some() {
            return;
        }
        state.end = Some(result);
        let reader = state.reader.take();
        drop(state);
        if let Some(reader) = reader {
            reader.wake();
        }
    }

    fn leave(&self) {
        let mut state = self.lock();
        state.gone = true;
        state.queue.clear();
    }

    /// Takes what is queued: one item without a copy, or several in one buffer.
    fn poll(&self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> {
        let mut state = self.lock();
        if state.queue.len() == 1 {
            let item = state.queue.pop_front().expect("one item");
            return Poll::Ready(Some(Ok(item)));
        }
        if !state.queue.is_empty() {
            let mut out = BytesMut::new();
            while let Some(front) = state.queue.front() {
                if !out.is_empty() && out.len() + front.len() > FULL {
                    break;
                }
                out.extend_from_slice(front);
                state.queue.pop_front();
            }
            return Poll::Ready(Some(Ok(out.freeze())));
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

    #[cfg(test)]
    fn snapshot(&self) -> (usize, u64) {
        let state = self.lock();
        (state.queue.len(), state.missed)
    }
}

/// Owned by the response. Dropping it (the client left) removes the listener.
pub(crate) struct Lease(Arc<Listener>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.leave();
    }
}

#[derive(Default)]
struct Hub {
    listeners: Vec<Arc<Listener>>,
    /// The last items, for a listener that comes later (`replay`).
    replay: VecDeque<Frame>,
    closed: bool,
}

/// One flow of items to `@stream` listeners, in this process.
#[pyclass(module = "vector2._native")]
pub(crate) struct Fanout {
    hub: Mutex<Hub>,
    encoder: Arc<Encoder>,
    replay: usize,
    capacity: usize,
    overflow: Overflow,
    max_listeners: usize,
}

impl Fanout {
    fn lock(&self) -> MutexGuard<'_, Hub> {
        self.hub.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[pymethods]
impl Fanout {
    #[new]
    #[pyo3(signature = (replay=0, buffer=64, overflow="drop_oldest", max_listeners=1000))]
    fn new(replay: usize, buffer: usize, overflow: &str, max_listeners: usize) -> PyResult<Self> {
        if buffer == 0 {
            return Err(PyValueError::new_err("buffer must be 1 or more"));
        }
        if max_listeners == 0 {
            return Err(PyValueError::new_err("max_listeners must be 1 or more"));
        }
        let overflow = match overflow {
            "drop_oldest" => Overflow::DropOldest,
            "drop_newest" => Overflow::DropNewest,
            other => {
                return Err(PyValueError::new_err(format!(
                    "overflow must be drop_oldest or drop_newest, not {other:?}"
                )));
            }
        };
        Ok(Self {
            hub: Mutex::default(),
            encoder: Arc::default(),
            replay,
            // Replayed items count against the buffer, so a StateFlow (buffer 1) holds the newest only.
            capacity: buffer,
            overflow,
            max_listeners,
        })
    }

    /// Encodes `item` once and gives it to every listener.
    fn emit(&self, item: &Bound<'_, PyAny>) -> PyResult<()> {
        let mut json = Vec::with_capacity(256);
        self.encoder.encode_into(&mut json, item)?;
        let frame = Frame::new(json)?;
        let mut hub = self.lock();
        if hub.closed {
            return Err(PyRuntimeError::new_err("the flow is closed"));
        }
        hub.listeners.retain(|listener| !listener.lock().gone);
        for listener in &hub.listeners {
            listener.offer(&frame);
        }
        if self.replay > 0 {
            if hub.replay.len() == self.replay {
                hub.replay.pop_front();
            }
            hub.replay.push_back(frame);
        }
        Ok(())
    }

    /// Makes `sink` answer with this flow, then returns. The response reads the
    /// queue of the listener until the flow ends or the client leaves.
    fn attach(&self, sink: PyRef<'_, Sink>, events: bool) -> PyResult<()> {
        let listener = Arc::new(Listener::new(events, self.capacity, self.overflow));
        {
            let mut hub = self.lock();
            if hub.closed {
                return Err(PyRuntimeError::new_err("the flow is closed"));
            }
            hub.listeners.retain(|old| !old.lock().gone);
            if hub.listeners.len() >= self.max_listeners {
                return Err(PyRuntimeError::new_err(format!(
                    "the flow has {} listeners already",
                    self.max_listeners
                )));
            }
            for frame in &hub.replay {
                listener.offer(frame);
            }
            hub.listeners.push(listener.clone());
        }
        if !sink.attach(Answer::Fanout(Lease(listener), events)) {
            return Err(PyRuntimeError::new_err(
                "a listener must be attached before its first item",
            ));
        }
        Ok(())
    }

    /// Ends every listener after what it holds. Emit after this raises.
    fn close(&self) {
        let mut hub = self.lock();
        hub.closed = true;
        for listener in hub.listeners.drain(..) {
            listener.end(Ok(()));
        }
    }

    /// Listeners that are still connected.
    #[getter]
    fn listeners(&self) -> usize {
        let mut hub = self.lock();
        hub.listeners.retain(|listener| !listener.lock().gone);
        hub.listeners.len()
    }

    #[getter]
    fn closed(&self) -> bool {
        self.lock().closed
    }
}

/// The network side of an attached listener. The same shape as `pipe::response`.
pub(crate) fn response(lease: Lease, events: bool, ticket: Ticket) -> Response {
    let (content_type, quiet) = if events {
        ("text/event-stream", ":\n\n")
    } else {
        ("application/x-ndjson", "\n")
    };
    let mut ticket = ticket;
    let parts = Parts::new(Bytes::from_static(quiet.as_bytes()), move |cx| {
        let part = lease.0.poll(cx);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(text: &str) -> Frame {
        Frame::new(text.as_bytes().to_vec()).unwrap()
    }

    fn listener(events: bool, capacity: usize, overflow: Overflow) -> Listener {
        Listener::new(events, capacity, overflow)
    }

    #[test]
    fn a_frame_is_built_once_for_both_formats() {
        let item = frame("{\"n\":1}");
        assert_eq!(&item.ndjson[..], b"{\"n\":1}\n");
        assert_eq!(&item.sse[..], b"data: {\"n\":1}\n\n");
    }

    #[test]
    fn an_item_too_big_for_one_event_is_refused() {
        let big = vec![b'x'; EVENT_MAX];
        assert!(Frame::new(big).is_err());
    }

    #[test]
    fn every_listener_shares_the_same_bytes() {
        let item = frame("{\"n\":1}");
        let first = listener(false, 4, Overflow::DropOldest);
        let second = listener(false, 4, Overflow::DropOldest);
        first.offer(&item);
        second.offer(&item);
        let a = first.lock().queue.front().unwrap().as_ptr();
        let b = second.lock().queue.front().unwrap().as_ptr();
        assert_eq!(a, b, "the same allocation, not a copy per listener");
    }

    #[test]
    fn drop_oldest_keeps_the_newest_and_counts_the_loss() {
        let slow = listener(false, 2, Overflow::DropOldest);
        for n in 0..5 {
            slow.offer(&frame(&format!("{n}")));
        }
        assert_eq!(slow.snapshot(), (2, 3));
        let queue: Vec<_> = slow.lock().queue.iter().cloned().collect();
        assert_eq!(queue, vec![Bytes::from("3\n"), Bytes::from("4\n")]);
    }

    #[test]
    fn drop_newest_keeps_the_oldest_and_counts_the_loss() {
        let slow = listener(false, 2, Overflow::DropNewest);
        for n in 0..5 {
            slow.offer(&frame(&format!("{n}")));
        }
        assert_eq!(slow.snapshot(), (2, 3));
        let queue: Vec<_> = slow.lock().queue.iter().cloned().collect();
        assert_eq!(queue, vec![Bytes::from("0\n"), Bytes::from("1\n")]);
    }

    #[test]
    fn a_fast_listener_is_not_held_back_by_a_slow_one() {
        let fast = listener(false, 2, Overflow::DropOldest);
        let slow = listener(false, 1, Overflow::DropOldest);
        for n in 0..10 {
            let item = frame(&format!("{n}"));
            fast.offer(&item);
            slow.offer(&item);
        }
        assert_eq!(fast.snapshot().0, 2);
        assert_eq!(slow.snapshot(), (1, 9));
    }

    #[test]
    fn leaving_removes_the_queue_and_later_items_are_ignored() {
        let gone = listener(false, 4, Overflow::DropOldest);
        gone.offer(&frame("1"));
        gone.leave();
        gone.offer(&frame("2"));
        assert_eq!(gone.snapshot(), (0, 0));
        assert!(gone.lock().gone);
    }

    #[test]
    fn end_after_items_drains_then_stops() {
        let item = listener(false, 4, Overflow::DropOldest);
        item.offer(&frame("1"));
        item.end(Ok(()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(item.poll(&mut cx), Poll::Ready(Some(Ok(_)))));
        assert!(matches!(item.poll(&mut cx), Poll::Ready(None)));
    }

    #[test]
    fn several_items_are_joined_up_to_the_buffer_size() {
        let many = listener(false, 1000, Overflow::DropOldest);
        let chunk = vec![b'a'; 30 * 1024];
        for _ in 0..4 {
            many.offer(&Frame::new(chunk.clone()).unwrap());
        }
        let mut cx = Context::from_waker(Waker::noop());
        match many.poll(&mut cx) {
            Poll::Ready(Some(Ok(part))) => assert!(part.len() <= FULL && part.len() >= 60 * 1024),
            other => panic!("expected a batch, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_listener_waits() {
        let empty = listener(false, 4, Overflow::DropOldest);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(empty.poll(&mut cx), Poll::Pending));
    }
}
