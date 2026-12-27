//! The body of a web answer that is a flow of BYTES, sent as the client takes it.
//! The transport gives it a seat of `max_live` (the one of event streams),
//! `write_timeout`, and no `request_deadline` after the first part. Dropping the body, as when the client
//! leaves, closes the flow.

use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use v2_abi::{Answer, Cell, Value};
use v2_core::{Broken, Parts, Response, Trailers};
use v2_loader::{Block, CallError, FlowReader, Set, write_log};

use super::web_answer::headers_of;
use crate::host::direct::refusal;

/// A flow without a piece for so long starts its answer all the same, so the
/// client knows: the time of the other streams.
const OPEN_AFTER: Duration = Duration::from_secs(1);
/// The most items taken in one ask.
const BLOCK: usize = 64;

type Got = Result<Option<Block>, CallError>;

/// The flow that ends `answer`, the answer of `service`, ready to be read. The
/// reader keeps `handle`, the caller of the request, until the flow is over.
pub(super) fn open(
    set: &Arc<Set>,
    service: u32,
    answer: Answer,
    tenant: Option<&str>,
    handle: Option<u64>,
) -> Result<FlowReader, Response> {
    let opened = set.flow_in(service, answer, tenant);
    let mut reader = opened.map_err(|error| refusal(&error));
    match (&mut reader, handle) {
        (Ok(reader), Some(handle)) => reader.hold_handle(handle),
        (Err(_), Some(handle)) => v2_loader::close_handle(handle),
        _ => {}
    }
    // A client that only listens is not an idle reader.
    reader.inspect(|reader| reader.set_live(true))
}

/// `head` with the flow as its body. A flow that fails before its first piece is
/// an ordinary answer with its status.
pub(super) async fn send(head: Response, mut reader: FlowReader, trailers: bool) -> Response {
    let first = poll_fn(|cx| reader.poll_block(cx, BLOCK));
    let first = match tokio::time::timeout(OPEN_AFTER, first).await {
        Ok(Err(error)) => return refusal(&error),
        Ok(got) => Some(got),
        // Too slow: the head goes out, and the flow is read on from there.
        Err(_) => None,
    };
    let end = trailers.then(Trailers::default);
    let mut body = Body { reader, first, unsent: false, failed: false, end: end.clone() };
    let parts = Parts::new(Bytes::new(), move |cx| body.poll(cx));
    head.parts(match end {
        Some(end) => parts.with_trailers(end),
        None => parts,
    })
}

struct Body {
    reader: FlowReader,
    first: Option<Got>,
    /// The last part may not be on the wire yet.
    unsent: bool,
    failed: bool,
    /// For a route with `trailers = true`.
    end: Option<Trailers>,
}

impl Body {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> {
        while !self.failed {
            let got = match self.first.take() {
                Some(got) => got,
                None => match self.reader.poll_block(cx, BLOCK) {
                    Poll::Ready(got) => got,
                    Poll::Pending => return Poll::Pending,
                },
            };
            match got {
                Ok(None) => return Poll::Ready(None),
                Ok(Some(block)) => match joined(block.items(), self.end.as_ref()) {
                    Some(bytes) if bytes.is_empty() => {}
                    Some(bytes) => {
                        self.unsent = true;
                        return Poll::Ready(Some(Ok(bytes)));
                    }
                    None => {
                        self.failed = true;
                        let text = "a module route gave a body flow with an item that is not bytes, or one after its trailers";
                        write_log(v2_abi::level::ERROR, text);
                    }
                },
                Err(error) => {
                    self.failed = true;
                    write_log(v2_abi::level::ERROR, &format!("the body flow of a module route failed: {error}"));
                }
            }
        }
        // An error throws away what the connection still holds, so one pause first.
        if std::mem::take(&mut self.unsent) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(Some(Err(Broken)))
    }
}

/// The bytes of a block as one part. With `end`, the last item of the flow may
/// be a list of trailers. `None`: an item is something else, or comes after them.
fn joined(items: &[Cell<'_>], end: Option<&Trailers>) -> Option<Bytes> {
    let mut out = Vec::new();
    for item in items {
        if end.is_some_and(|end| end.get().is_some()) {
            return None;
        }
        match (item.get(), end) {
            (Value::Bytes(bytes), _) => out.extend_from_slice(bytes),
            (list @ Value::List(_), Some(end)) => {
                // The same names are refused as in the head of the answer.
                let trailers = headers_of(list).ok()?;
                drop(end.set(trailers.into_iter().collect()));
            }
            _ => return None,
        }
    }
    Some(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bytes_are_a_body() {
        let pieces = [Cell::bytes(b"ab").unwrap(), Cell::bytes(b"c").unwrap()];
        assert_eq!(joined(&pieces, None).as_deref(), Some(&b"abc"[..]));
        assert!(joined(&[Cell::bytes(b"a").unwrap(), Cell::int(1)], None).is_none());
        let pair = [Cell::text("x-sum").unwrap(), Cell::text("3").unwrap()];
        let rows = [Cell::list(&pair).unwrap()];
        let last = [Cell::list(&rows).unwrap()];
        let end = Trailers::default();
        assert!(joined(&last, None).is_none());
        assert!(joined(&last, Some(&end)).is_some());
        assert_eq!(end.get().map(|map| map.len()), Some(1));
        // Nothing comes after the trailers.
        assert!(joined(&pieces, Some(&end)).is_none());
    }
}
