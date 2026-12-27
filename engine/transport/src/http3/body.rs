//! Reads the body of a request, exactly as long as it says.

use std::sync::atomic::Ordering::Relaxed;

use bytes::{Buf, Bytes, BytesMut};
use http::HeaderMap;
use http::header::CONTENT_LENGTH;
use v2_core::Error;
use v2_runtime::{BodyFault, BodyRule};

use super::Stream;
use super::quic::{HeadBudget, STREAM_ENDED};

pub(super) enum BodyError {
    /// The client reset the stream or disconnected.
    Gone,
    Refuse(Error),
}

/// The most empty DATA frames, and trailers, in one body.
const MOST_EMPTY_PARTS: u32 = 1000;

pub(super) async fn read_body(
    stream: &mut Stream,
    state: Option<&HeadBudget>,
    headers: &HeaderMap,
    rule: BodyRule,
    max: usize,
) -> Result<Bytes, BodyError> {
    let bad = BodyError::Refuse(Error::BadRequest);
    let max = match rule {
        BodyRule::Forbidden => 0,
        BodyRule::Allowed => max,
    };
    let too_large = || match rule {
        BodyRule::Forbidden => BodyError::Refuse(Error::BadRequest),
        BodyRule::Allowed => BodyError::Refuse(Error::BodyTooLarge),
    };
    let Ok(declared) = content_length(headers) else {
        return Err(bad);
    };
    if declared.is_some_and(|n| n > max as u64) {
        return Err(too_large());
    }
    let mut first = Bytes::new();
    let mut many = BytesMut::new();
    let mut empty = 0;
    let mut went_on = false;
    loop {
        let Some(mut chunk) = stream.recv_data().await.map_err(|_| BodyError::Gone)? else {
            // h3 0.0.9 also says None for an empty DATA frame and for trailers.
            // Only the end of the stream ends the body.
            if state.is_none_or(|state| state.load(Relaxed) == STREAM_ENDED) {
                break;
            }
            empty += 1;
            if empty > MOST_EMPTY_PARTS {
                return Err(bad);
            }
            continue;
        };
        went_on |= empty > 0;
        let size = chunk.remaining();
        if first.len() + many.len() + size > max {
            return Err(too_large());
        }
        if !many.is_empty() {
            many.extend_from_slice(&chunk.copy_to_bytes(size));
        } else if first.is_empty() {
            // No copy for the common case of one chunk.
            first = chunk.copy_to_bytes(size);
        } else {
            many.extend_from_slice(&first);
            many.extend_from_slice(&chunk.copy_to_bytes(size));
            first.clear();
        }
    }
    // Data after trailers is not allowed. h3 does not say which None was the
    // trailers, so a body with an empty part before them is refused too.
    if went_on && !matches!(stream.recv_trailers().await, Ok(None)) {
        return Err(bad);
    }
    let body = if many.is_empty() {
        first
    } else {
        many.freeze()
    };
    if declared.is_some_and(|n| n != body.len() as u64) {
        return Err(bad);
    }
    Ok(body)
}

/// The body of an HTTP/3 request, for a route that reads it in pieces.
pub(super) struct Source<'a> {
    stream: &'a mut Stream,
    state: Option<&'a HeadBudget>,
    empty: u32,
    went_on: bool,
}

impl<'a> Source<'a> {
    pub(super) fn new(stream: &'a mut Stream, state: Option<&'a HeadBudget>) -> Self {
        Self { stream, state, empty: 0, went_on: false }
    }
}

impl crate::flowing::Source for Source<'_> {
    async fn piece(&mut self) -> Result<Option<Bytes>, BodyFault> {
        loop {
            let Some(mut chunk) = self.stream.recv_data().await.map_err(|_| BodyFault::Gone)? else {
                // As in `read_body`: only the end of the stream ends the body.
                if self.state.is_none_or(|state| state.load(Relaxed) == STREAM_ENDED) {
                    if self.went_on && !matches!(self.stream.recv_trailers().await, Ok(None)) {
                        return Err(BodyFault::Bad);
                    }
                    return Ok(None);
                }
                self.empty += 1;
                if self.empty > MOST_EMPTY_PARTS {
                    return Err(BodyFault::Bad);
                }
                continue;
            };
            self.went_on |= self.empty > 0;
            let size = chunk.remaining();
            if size > 0 {
                return Ok(Some(chunk.copy_to_bytes(size)));
            }
        }
    }
}

/// Refuses repeated or malformed values (RFC 9110, section 8.6).
pub(super) fn content_length(headers: &HeaderMap) -> Result<Option<u64>, ()> {
    let mut values = headers.get_all(CONTENT_LENGTH).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let text = value.to_str().map_err(|_| ())?;
    if values.next().is_some() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    text.parse().map(Some).map_err(|_| ())
}
