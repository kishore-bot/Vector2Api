//! The body of an answer over TCP.

use std::fmt;
use std::future::Future as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::HeaderMap;
use hyper::body::{Body, Frame, SizeHint};
use tokio::time::{Instant, Sleep, sleep_until};
use v2_core::pulse::Outcome;
use v2_core::{Broken, Parts};

use super::finish::Finish;
use crate::protocol::{End, Ending};

/// Parts that arrive over time, with a sign of life when none does.
pub(super) struct Stream {
    parts: Parts,
    heartbeat: Duration,
    quiet: Pin<Box<Sleep>>,
    expires: Option<Pin<Box<Sleep>>>,
}

impl Stream {
    /// `limit` ends a stream that would never end by itself.
    pub(super) fn new(parts: Parts, heartbeat: Duration, limit: Option<Duration>) -> Self {
        let now = Instant::now();
        Self {
            parts,
            heartbeat,
            quiet: Box::pin(sleep_until(now + heartbeat)),
            expires: limit.map(|limit| Box::pin(sleep_until(now + limit))),
        }
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, BodyFailure>>> {
        if self
            .expires
            .as_mut()
            .is_some_and(|sleep| sleep.as_mut().poll(cx).is_ready())
        {
            return Poll::Ready(Some(Err(BodyFailure::Deadline)));
        }
        let next = catch_unwind(AssertUnwindSafe(|| self.parts.poll_next(cx)));
        match next {
            Ok(Poll::Ready(Some(Ok(bytes)))) => {
                self.quiet.as_mut().reset(Instant::now() + self.heartbeat);
                Poll::Ready(Some(Ok(Frame::data(bytes))))
            }
            // The trailers are taken once, so the next poll is the end.
            Ok(Poll::Ready(None)) => Poll::Ready(self.parts.trailers().map(|end| Ok(Frame::trailers(end)))),
            Ok(Poll::Ready(Some(Err(_)))) | Err(_) => Poll::Ready(Some(Err(BodyFailure::Source))),
            Ok(Poll::Pending)
                if !self.parts.quiet.is_empty() && self.quiet.as_mut().poll(cx).is_ready() =>
            {
                self.quiet.as_mut().reset(Instant::now() + self.heartbeat);
                Poll::Ready(Some(Ok(Frame::data(self.parts.quiet.clone()))))
            }
            Ok(Poll::Pending) => Poll::Pending,
        }
    }
}

pub(crate) struct TcpBody {
    first: Bytes,
    stream: Option<Stream>,
    finish: Option<Finish>,
    trailed: Option<Box<Trailed>>,
}

impl TcpBody {
    /// A small standalone response, for example a listener's upgrade refusal.
    pub(crate) fn full(first: Bytes) -> Self {
        Self {
            first,
            stream: None,
            finish: None,
            trailed: None,
        }
    }

    pub(super) fn answer(first: Bytes, stream: Option<Stream>, finish: Finish) -> Self {
        Self {
            first,
            stream,
            finish: Some(finish),
            trailed: None,
        }
    }

    pub(super) fn trailed(first: Bytes, trailed: Trailed, finish: Finish) -> Self {
        Self {
            first,
            stream: None,
            finish: Some(finish),
            trailed: Some(Box::new(trailed)),
        }
    }
}

#[derive(Debug)]
pub(crate) enum BodyFailure {
    Source,
    Deadline,
}

impl fmt::Display for BodyFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Source => "response stream failed",
            Self::Deadline => "response stream expired",
        })
    }
}

impl std::error::Error for BodyFailure {}

impl Body for TcpBody {
    type Data = Bytes;
    type Error = BodyFailure;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BodyFailure>>> {
        let this = self.get_mut();
        if let Some(body) = this.trailed.as_mut() {
            return body.poll(cx, &mut this.first).map(|part| match part {
                Ok(data) => Some(Ok(Frame::data(data))),
                Err((trailers, outcome)) => {
                    this.trailed = None;
                    if let Some(finish) = &mut this.finish {
                        finish.result = Some(outcome);
                        finish.handled();
                    }
                    Some(Ok(Frame::trailers(trailers)))
                }
            });
        }
        if !this.first.is_empty() {
            let first = std::mem::take(&mut this.first);
            if this.stream.is_none()
                && let Some(finish) = &mut this.finish
            {
                finish.handled();
            }
            return Poll::Ready(Some(Ok(Frame::data(first))));
        }
        let Some(stream) = this.stream.as_mut() else {
            return Poll::Ready(None);
        };
        let frame = stream.poll(cx);
        let trailers = matches!(&frame, Poll::Ready(Some(Ok(frame))) if frame.is_trailers());
        match frame {
            // Trailers are the last frame: the source is not polled again.
            _ if trailers => {
                this.stream = None;
                if let Some(finish) = &mut this.finish {
                    finish.handled();
                }
            }
            Poll::Ready(None) => {
                this.stream = None;
                if let Some(finish) = &mut this.finish {
                    finish.handled();
                }
            }
            Poll::Ready(Some(Err(ref error))) => {
                this.stream = None;
                if let Some(finish) = &mut this.finish {
                    finish.result = Some(match error {
                        BodyFailure::Source => Outcome::Error,
                        BodyFailure::Deadline => Outcome::Deadline,
                    });
                }
            }
            _ => {}
        }
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.first.is_empty() && self.stream.is_none() && self.trailed.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        if self.stream.is_some() || self.trailed.is_some() {
            SizeHint::default()
        } else {
            SizeHint::with_exact(self.first.len() as u64)
        }
    }
}

/// A body that ends with trailers, whatever happens to its source.
pub(super) struct Trailed {
    source: Option<Timed>,
    end: Option<End>,
    expires: Pin<Box<Sleep>>,
}

impl Trailed {
    pub(super) fn new(parts: Option<Parts>, end: End, deadline: Instant) -> Self {
        Self {
            source: parts.map(|parts| Timed::new(parts, deadline)),
            end: Some(end),
            expires: Box::pin(sleep_until(deadline)),
        }
    }

    /// The next part, or the trailers in `Err`. Not polled again after those.
    fn poll(
        &mut self,
        cx: &mut Context<'_>,
        first: &mut Bytes,
    ) -> Poll<Result<Bytes, (HeaderMap, Outcome)>> {
        let ending = if self.expires.as_mut().poll(cx).is_ready() {
            Ending::Deadline
        } else if !first.is_empty() {
            return Poll::Ready(Ok(std::mem::take(first)));
        } else if let Some(source) = &self.source {
            match catch_unwind(AssertUnwindSafe(|| source.poll(cx))) {
                Ok(Poll::Pending) => return Poll::Pending,
                Ok(Poll::Ready(Ok(Some(Ok(part))))) => return Poll::Ready(Ok(part)),
                Ok(Poll::Ready(Ok(None))) => Ending::Whole,
                Ok(Poll::Ready(Ok(Some(Err(Broken))))) | Err(_) => Ending::Failed,
                Ok(Poll::Ready(Err(Expired))) => Ending::Deadline,
            }
        } else {
            Ending::Whole
        };
        self.source = None;
        first.clear();
        let end = self.end.take().expect("polled once after the end");
        Poll::Ready(Err(end(ending)))
    }
}

/// The deadline took the source away.
struct Expired;

/// A source that is dropped at the deadline. A client that grants no
/// flow-control window stops Hyper from polling the body, so the deadline must
/// not depend on a poll.
struct Timed {
    source: Arc<Mutex<Option<Parts>>>,
    expiry: tokio::task::JoinHandle<()>,
}

impl Timed {
    fn new(source: Parts, deadline: Instant) -> Self {
        let source = Arc::new(Mutex::new(Some(source)));
        let held = source.clone();
        let expiry = tokio::spawn(async move {
            sleep_until(deadline).await;
            held.lock().unwrap_or_else(PoisonError::into_inner).take();
        });
        Self { source, expiry }
    }

    fn poll(&self, cx: &mut Context<'_>) -> Poll<Result<Option<Result<Bytes, Broken>>, Expired>> {
        let mut source = self.source.lock().unwrap_or_else(PoisonError::into_inner);
        match source.as_mut() {
            Some(source) => source.poll_next(cx).map(Ok),
            None => Poll::Ready(Err(Expired)),
        }
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        self.expiry.abort();
        self.source
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}
