//! Sends an answer. Each write has a deadline.

use std::panic::AssertUnwindSafe;
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use h3::error::{Code, StreamError};
use http::header::{CONTENT_LENGTH, UPGRADE};
use http::{HeaderName, HeaderValue, Method, StatusCode};
use tokio::time::{sleep, timeout};
use v2_core::{Parts, Response};

use super::Stream;
use super::quic::ClientGone;
use crate::Limits;

/// Sends a full response. Returns false when the client did not take it.
pub(super) async fn send(
    stream: &mut Stream,
    method: &Method,
    mut response: Response,
    limit: Duration,
) -> bool {
    // An answer to HEAD never has a body (RFC 9110, section 9.3.2). It says the
    // length the GET answer has instead (section 8.6), unless the route set one.
    let body = if method == Method::HEAD {
        if !response.body.is_empty()
            && !response
                .headers
                .iter()
                .any(|(name, _)| *name == CONTENT_LENGTH)
        {
            let length = HeaderValue::from(response.body.len());
            response.headers.push((CONTENT_LENGTH, length));
        }
        Bytes::new()
    } else {
        response.body
    };
    let head = head_of(response.status, response.headers);
    match timeout(limit, write(stream, head, body)).await {
        Ok(sent) => sent.is_ok(),
        Err(_) => {
            stream.stop_stream(Code::H3_REQUEST_CANCELLED);
            false
        }
    }
}

fn head_of(status: StatusCode, headers: Vec<(HeaderName, HeaderValue)>) -> http::Response<()> {
    let mut head = http::Response::new(());
    *head.status_mut() = status;
    for (name, value) in headers {
        // Belongs to one connection, so HTTP/3 forbids it. A 426 of a session
        // route would name it.
        if name == UPGRADE {
            continue;
        }
        head.headers_mut().append(name, value);
    }
    head
}

#[derive(PartialEq, Eq)]
pub(super) enum WriteEnd {
    Sent,
    Cancelled,
    Failed,
}

impl WriteEnd {
    pub(super) fn sent(sent: bool) -> Self {
        if sent { Self::Sent } else { Self::Cancelled }
    }
}

/// Sends a response whose body has no known end. The request deadline does not
/// apply. Every single write still has to finish in time.
pub(super) async fn send_parts(
    stream: &mut Stream,
    response: Response,
    mut parts: Parts,
    mut gone: ClientGone,
    limits: &Limits,
) -> WriteEnd {
    let limit = limits.write_timeout;
    let head = head_of(response.status, response.headers);
    let mut sent = timeout(limit, stream.send_response(head)).await;
    // Well before the idle timeout would close a quiet connection.
    let quiet = limits.idle_timeout / 3;
    while matches!(sent, Ok(Ok(()))) {
        let part = tokio::select! {
            biased;
            () = &mut gone => return WriteEnd::Cancelled,
            part = AssertUnwindSafe(parts.next()).catch_unwind() => part,
            () = sleep(quiet), if !parts.quiet.is_empty() => Ok(Some(Ok(parts.quiet.clone()))),
        };
        match part {
            // An empty DATA frame looks like the end to clients built on h3.
            Ok(Some(Ok(part))) if part.is_empty() => {}
            Ok(Some(Ok(part))) => sent = timeout(limit, stream.send_data(part)).await,
            Ok(None) => {
                if let Some(end) = parts.trailers() {
                    sent = timeout(limit, stream.send_trailers(end)).await;
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
                return WriteEnd::sent(matches!(timeout(limit, stream.finish()).await, Ok(Ok(()))));
            }
            Ok(Some(Err(_))) | Err(_) => {
                // Never a normal end: the client must see that something is missing.
                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                return WriteEnd::Failed;
            }
        }
    }
    stream.stop_stream(Code::H3_REQUEST_CANCELLED);
    WriteEnd::Cancelled
}

async fn write(
    stream: &mut Stream,
    head: http::Response<()>,
    body: Bytes,
) -> Result<(), StreamError> {
    stream.send_response(head).await?;
    if !body.is_empty() {
        stream.send_data(body).await?;
    }
    stream.finish().await
}
