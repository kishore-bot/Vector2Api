//! Whether an answer is compressed. The engine decides here; a module does the work.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use http::header::{CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use v2_core::Response;
use v2_security::add_vary;

use super::Asked;
use super::accept::{Accepted, Coding, negotiate};

/// Types that are already compressed, or gain nothing from it.
const NO_GAIN_PREFIXES: [&str; 3] = ["image/", "video/", "audio/"];
const NO_GAIN_TYPES: [&str; 11] = [
    "application/zip",
    "application/gzip",
    "application/x-gzip",
    "application/zstd",
    "application/x-7z-compressed",
    "application/x-rar-compressed",
    "application/x-bzip2",
    "application/x-xz",
    "application/pdf",
    "font/woff2",
    "font/woff",
];

/// The compressed bytes, at once or later. None: the body goes out as it is.
pub enum Encoded {
    Now(Option<Bytes>),
    Later(Pin<Box<dyn Future<Output = Option<Bytes>> + Send>>),
}

/// The work of compression. It must not hold up the calling thread for long.
pub trait Encoder: Send + Sync + 'static {
    fn encode(&self, coding: Coding, body: &Bytes) -> Encoded;
}

/// `[compression]` of an app whose module is in use.
pub struct Compression {
    /// Smaller bodies are sent as they are.
    threshold: usize,
    /// In the order of preference.
    codings: Box<[Coding]>,
    encoder: Arc<dyn Encoder>,
}

/// Work that the transport waits for. Dropping it leaves the answer as it is.
pub struct PendingEncode {
    work: Pin<Box<dyn Future<Output = Option<Bytes>> + Send>>,
    coding: Coding,
    identity_refused: bool,
}

impl PendingEncode {
    /// The response changes only when the whole result is there.
    pub async fn apply(self, response: &mut Response) {
        if let Some(body) = self.work.await {
            encoded(response, self.coding, body, self.identity_refused);
        }
    }
}

impl Compression {
    pub fn new(threshold: usize, codings: Vec<Coding>, encoder: Arc<dyn Encoder>) -> Self {
        Self {
            threshold,
            codings: codings.into(),
            encoder,
        }
    }

    pub(crate) fn accepted(&self, headers: &HeaderMap) -> Accepted {
        negotiate(headers, &self.codings)
    }

    pub(crate) fn decide(&self, asked: &Asked, response: &mut Response) -> Option<PendingEncode> {
        if never(response) {
            return None;
        }
        let Accepted {
            coding,
            identity_refused,
        } = asked.accept;
        if response.status == StatusCode::NOT_MODIFIED {
            // What the 200 would say, so that a cache keeps its copies apart.
            vary(response);
            if coding.is_some() {
                weaken_etag(response);
            }
            return None;
        }
        if response.body.is_empty() {
            return None;
        }
        // Also when this answer stays as it is: another request may get it compressed.
        vary(response);
        let coding = coding?;
        let small = !identity_refused && response.body.len() < self.threshold;
        if small || !gains(response) {
            return None;
        }
        if asked.head {
            // The tag that the GET answer has. Its length is not known without the work.
            weaken_etag(response);
            response.body = Bytes::new();
            response.headers.retain(|(name, _)| *name != CONTENT_LENGTH);
            return None;
        }
        match self.encoder.encode(coding, &response.body) {
            Encoded::Now(found) => {
                if let Some(body) = found {
                    encoded(response, coding, body, identity_refused);
                }
                None
            }
            Encoded::Later(work) => Some(PendingEncode {
                work,
                coding,
                identity_refused,
            }),
        }
    }
}

fn header<'a>(response: &'a Response, name: &HeaderName) -> Option<&'a HeaderValue> {
    let found = response.headers.iter().find(|(found, _)| found == name);
    found.map(|(_, value)| value)
}

/// A stream, a range, an answer that has a coding, or one that says not to.
fn never(response: &Response) -> bool {
    let status = response.status;
    response.parts.is_some()
        || status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::PARTIAL_CONTENT
        || response.headers.iter().any(|(name, value)| {
            *name == CONTENT_ENCODING
                || *name == CONTENT_RANGE
                || (*name == CACHE_CONTROL && lists(value, "no-transform"))
        })
}

fn lists(value: &HeaderValue, token: &str) -> bool {
    let mut parts = value.as_bytes().split(|&byte| byte == b',');
    parts.any(|one| one.trim_ascii().eq_ignore_ascii_case(token.as_bytes()))
}

/// The content type list of 1.0.0, and never a stream of events or gRPC.
fn gains(response: &Response) -> bool {
    let Some(value) = header(response, &CONTENT_TYPE) else {
        return true;
    };
    let kind = value.as_bytes().split(|&byte| byte == b';').next();
    let kind = kind.unwrap_or_default().trim_ascii();
    let starts = |prefix: &str| {
        let found = kind.get(..prefix.len());
        found.is_some_and(|found| found.eq_ignore_ascii_case(prefix.as_bytes()))
    };
    let is = |name: &str| kind.eq_ignore_ascii_case(name.as_bytes());
    if is("image/svg+xml") {
        return true;
    }
    !(NO_GAIN_PREFIXES.iter().any(|prefix| starts(prefix))
        || starts("application/grpc")
        || is("text/event-stream")
        || NO_GAIN_TYPES.iter().any(|name| is(name)))
}

fn vary(response: &mut Response) {
    let line = HeaderValue::from_static("Accept-Encoding");
    add_vary(&mut response.headers, "accept-encoding", line);
}

/// A strong tag names exact bytes, which these are no longer.
fn weaken_etag(response: &mut Response) {
    for (name, value) in &mut response.headers {
        if *name == ETAG && value.as_bytes().starts_with(b"\"") {
            let weak = [b"W/", value.as_bytes()].concat();
            if let Ok(weak) = HeaderValue::from_bytes(&weak) {
                *value = weak;
            }
        }
    }
}

fn encoded(response: &mut Response, coding: Coding, body: Bytes, identity_refused: bool) {
    // Larger than before is only sent to a client that takes nothing else.
    if body.len() >= response.body.len() && !identity_refused {
        return;
    }
    response.body = body;
    response.headers.retain(|(name, _)| *name != CONTENT_LENGTH);
    let coding = HeaderValue::from_static(coding.name());
    response.headers.push((CONTENT_ENCODING, coding));
    weaken_etag(response);
}
