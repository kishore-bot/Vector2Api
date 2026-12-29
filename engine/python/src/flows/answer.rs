//! A flow as the answer of a `@stream`: the network thread reads it itself, so
//! no Python runs. Each event was written as JSON when it was sent.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::StatusCode;
use http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE, VARY};
use http::HeaderValue;
use v2_core::{Broken, Parts, Response};
use v2_flow::{Got, Reader};
use v2_loader::CallError;

use super::event::{Item, Why};
use super::module::{BLOCK, Source};
use crate::bridge::inbox::Ticket;
use crate::bridge::pipe::{EVENT_END, EVENT_MAX, EVENT_PREFIX};

/// A flow of a module without an item for so long starts its answer all the
/// same, so the client knows: `_OPEN_AFTER` of `_loop.py`.
const OPEN_AFTER: Duration = Duration::from_secs(1);

/// What a `@stream` returned, on its way to a client.
pub(crate) enum Taken {
    /// Events of the app, with what was already taken. No reader: it is over.
    Events {
        ready: VecDeque<Arc<Item>>,
        reader: Option<Reader<Item, Why>>,
        /// Stored events up to this place were read from the table.
        past: i64,
        /// Stored events: a reader that fell behind is cut, never skipped.
        durable: bool,
    },
    Module {
        source: Source,
        /// The last part may not be on the wire yet.
        unsent: bool,
        /// It failed: the client gets a cut body, after the items before.
        failed: bool,
    },
}

impl Taken {
    pub(super) fn new(
        ready: VecDeque<Arc<Item>>,
        reader: Option<Reader<Item, Why>>,
        past: i64,
        durable: bool,
    ) -> Self {
        Self::Events { ready, reader, past, durable }
    }

    pub(super) fn module(source: Source) -> Self {
        if let Some(reader) = &source.reader {
            // A client that only listens is not an idle reader.
            reader.set_live(true);
        }
        Self::Module {
            source,
            unsent: false,
            failed: false,
        }
    }

    /// Waits, before the head of the answer is written, until a flow of a module
    /// has an item or has ended. A failure before that is returned, so that it
    /// is an ordinary answer with its status. The events of the app have no
    /// refusal at the start, so they do not wait.
    pub(crate) async fn refused(&mut self) -> Option<CallError> {
        let Self::Module { source, .. } = self else {
            return None;
        };
        let first = poll_fn(|cx| source.poll_first(cx.waker()));
        // Too slow: the head goes out, and the flow is read on from here.
        tokio::time::timeout(OPEN_AFTER, first).await.ok()?.err()
    }

    /// The next bytes for the client. `Ready(None)`: the end.
    fn poll(&mut self, cx: &mut Context<'_>, events: bool) -> Part {
        match self {
            Self::Events { ready, reader, past, durable } => {
                let mut out = Vec::new();
                for item in ready.drain(..) {
                    frame(&mut out, &item, events);
                }
                while out.is_empty()
                    && let Some(open) = reader
                {
                    let mut block = Vec::new();
                    match open.poll_block(cx, BLOCK, &mut block) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(got) => {
                            // A failed `@state` run cuts the body, never ends it.
                            if got.is_err() {
                                *reader = None;
                                return Poll::Ready(Some(Err(Broken)));
                            }
                            // The client connects again with its last id.
                            if *durable && open.missed() > 0 {
                                *reader = None;
                                return Poll::Ready(Some(Err(Broken)));
                            }
                            if !matches!(got, Ok(Got::More)) {
                                *reader = None;
                            }
                        }
                    }
                    for item in block.iter().filter(|item| item.place == 0 || item.place > *past) {
                        frame(&mut out, item, events);
                    }
                }
                Poll::Ready((!out.is_empty()).then(|| Ok(out.into())))
            }
            Self::Module {
                source,
                unsent,
                failed,
            } => {
                if !*failed {
                    match module_part(source, cx, events) {
                        (_, true) => *failed = true,
                        (part, false) => {
                            *unsent = matches!(part, Poll::Ready(Some(_)));
                            return part;
                        }
                    }
                    // What came before the failure goes first.
                    if let Some(out) = source.last.take() {
                        *unsent = true;
                        return Poll::Ready(Some(Ok(out)));
                    }
                }
                // An error throws away what the connection still holds, so
                // one pause first.
                if std::mem::take(unsent) {
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                Poll::Ready(Some(Err(Broken)))
            }
        }
    }
}

type Part = Poll<Option<Result<Bytes, Broken>>>;

/// All items of a module that are ready, as one part. True: the flow failed,
/// and `source.last` holds what came before that.
fn module_part(source: &mut Source, cx: &mut Context<'_>, events: bool) -> (Part, bool) {
    let mut out = Vec::new();
    loop {
        // Only the first item is waited for.
        if !out.is_empty() && source.ready.is_empty() {
            break;
        }
        let piece = match source.poll(cx.waker()) {
            Poll::Pending => return (Poll::Pending, false),
            Poll::Ready(Ok(Some(piece))) => piece,
            Poll::Ready(Ok(None)) => break,
            Poll::Ready(Err(error)) => {
                v2_loader::write_log(v2_abi::level::ERROR, &format!("a flow failed: {error}"));
                return (Poll::Pending, true);
            }
        };
        let start = out.len();
        if events {
            out.extend_from_slice(EVENT_PREFIX);
        }
        let written = piece.write(&mut out);
        out.extend_from_slice(if events { EVENT_END } else { b"\n" });
        if !written || events && out.len() - start > EVENT_MAX {
            v2_loader::write_log(
                v2_abi::level::ERROR,
                "a flow of a module has an item that cannot be sent: a list, or too large for an event",
            );
            out.truncate(start);
            source.last = (!out.is_empty()).then(|| out.into());
            return (Poll::Pending, true);
        }
    }
    (Poll::Ready((!out.is_empty()).then(|| Ok(out.into()))), false)
}

fn frame(out: &mut Vec<u8>, item: &Item, events: bool) {
    if events {
        if let Some(id) = &item.id {
            out.extend_from_slice(b"id: ");
            out.extend_from_slice(id.as_bytes());
            out.push(b'\n');
        }
        out.extend_from_slice(EVENT_PREFIX);
        out.extend_from_slice(&item.json);
        out.extend_from_slice(EVENT_END);
    } else {
        out.extend_from_slice(&item.json);
        out.push(b'\n');
    }
}

/// The flow for a session: its items as lines, which the network sends one by
/// one as messages.
pub(crate) fn parts(mut flow: Taken) -> Parts {
    Parts::new(Bytes::new(), move |cx| flow.poll(cx, false))
}

pub(crate) fn response(mut flow: Taken, events: bool, mut ticket: Ticket) -> Response {
    let (content_type, quiet) = if events {
        ("text/event-stream", ":\n\n")
    } else {
        ("application/x-ndjson", "\n")
    };
    let parts = Parts::new(Bytes::from_static(quiet.as_bytes()), move |cx| {
        let part = flow.poll(cx, events);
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
