//! An answer: status, headers, and a body that is whole or comes in parts.

use std::fmt;
use std::task::{Context, Poll};

use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};

/// The source of a stream failed after the response had started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

type Source = Box<dyn FnMut(&mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> + Send>;

/// Where a source puts the trailers of its answer, before it returns `None`.
pub type Trailers = Arc<OnceLock<HeaderMap>>;

/// A response body that arrives in parts. Dropping it is how a transport stops
/// the source.
pub struct Parts {
    source: Source,
    /// Sent when nothing happened for a while. It keeps the connection alive
    /// and means nothing to the client.
    pub quiet: Bytes,
    /// Set for an answer that may end with trailers.
    end: Option<Trailers>,
}

impl Parts {
    /// `source` is polled like a future. It returns `None` at the end and is not
    /// polled again after that or after an error.
    pub fn new<F>(quiet: Bytes, source: F) -> Self
    where
        F: FnMut(&mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> + Send + 'static,
    {
        Self {
            source: Box::new(source),
            quiet,
            end: None,
        }
    }

    /// The source fills `end` to close the answer with trailers.
    #[must_use]
    pub fn with_trailers(mut self, end: Trailers) -> Self {
        self.end = Some(end);
        self
    }

    /// The trailers, once the source has ended. HTTP/2 and 3 carry them.
    pub fn trailers(&mut self) -> Option<HeaderMap> {
        self.end.take()?.get().cloned()
    }

    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> {
        (self.source)(cx)
    }

    /// Losing this future loses no part.
    pub async fn next(&mut self) -> Option<Result<Bytes, Broken>> {
        std::future::poll_fn(|cx| (self.source)(cx)).await
    }
}

impl fmt::Debug for Parts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parts").finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: StatusCode,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Bytes,
    /// Follows `body`.
    pub parts: Option<Parts>,
}

impl Response {
    pub fn empty(status: StatusCode) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Bytes::new(),
            parts: None,
        }
    }

    pub fn json(body: Vec<u8>) -> Self {
        Self::empty(StatusCode::OK)
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body)
    }

    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.push((name, value));
        self
    }

    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    pub fn parts(mut self, parts: Parts) -> Self {
        self.parts = Some(parts);
        self
    }
}

/// Headers the engine sets itself. A handler may not set them.
const ENGINE_HEADERS: [&str; 7] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "upgrade",
    "te",
    "trailer",
];

/// Checks a header that a handler sets on a response. The name must be a token,
/// the value must have no control characters or line breaks, and connection
/// fields are refused (RFC 9114, section 4.2).
pub fn response_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), &'static str> {
    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "is not a valid header name")?;
    if ENGINE_HEADERS.contains(&name.as_str()) {
        return Err("is set by the engine and cannot be set by a handler");
    }
    let value =
        HeaderValue::from_str(value).map_err(|_| "has a control character or a line break")?;
    Ok((name, value))
}
