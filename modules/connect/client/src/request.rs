//! A request: method, URL, headers and a body in one block of bytes.

use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method};
use http_body_util::Full;

use crate::error::{Error, Kind};
use crate::target::Target;

/// The largest body that a request may carry.
pub const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;
/// The most headers of one request.
const MAX_HEADERS: usize = 64;
/// The longest limit one request may ask for, the same as for `Options`.
const MAX_LIMIT: Duration = Duration::from_secs(600);
/// Headers that only the client sets: a caller that sets one is refused.
const CLIENT_OWNED: &[&str] = &["host", "content-length", "transfer-encoding", "connection", "upgrade", "te", "trailer", "keep-alive", "proxy-connection"];

/// One request to send.
#[derive(Clone)]
pub struct Request {
    method: Method,
    url: String,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Bytes,
    pub(crate) limit: Option<Duration>,
    pub(crate) body_idle: Option<Duration>,
}

impl Request {
    /// A request with this method and URL. The URL is checked when it is sent.
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self { method, url: url.into(), headers: Vec::new(), body: Bytes::new(), limit: None, body_idle: None }
    }

    /// A `POST` request.
    pub fn post(url: impl Into<String>) -> Self {
        Self::new(Method::POST, url)
    }

    /// A `GET` request.
    pub fn get(url: impl Into<String>) -> Self {
        Self::new(Method::GET, url)
    }

    /// Adds a header. The client's own headers (`host`, `content-length`, ...) are
    /// refused, and so are more than 64 headers.
    ///
    /// # Errors
    /// The name or the value is not a valid header, or the header is client-owned.
    pub fn header(mut self, name: &str, value: &str) -> Result<Self, Error> {
        if self.headers.len() >= MAX_HEADERS {
            return Err(Error::new(Kind::Refused, "too many headers"));
        }
        if CLIENT_OWNED.iter().any(|owned| owned.eq_ignore_ascii_case(name)) {
            return Err(Error::new(Kind::Refused, "the client sets this header itself"));
        }
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| Error::new(Kind::Refused, "a header name is not valid"))?;
        let value = HeaderValue::from_str(value).map_err(|_| Error::new(Kind::Refused, "a header value is not valid"))?;
        self.headers.push((name, value));
        Ok(self)
    }

    pub(crate) fn method(&self) -> &Method {
        &self.method
    }

    /// The URL as given. Checked when the request is sent.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Sets the body.
    #[must_use]
    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = body.into();
        self
    }

    /// The time for this request in place of the client's `first_byte` and `total`,
    /// for a large body on a slow line. At most 600 s.
    #[must_use]
    pub fn limit(mut self, limit: Duration) -> Self {
        self.limit = Some(limit.min(MAX_LIMIT));
        self
    }

    /// For a large download: `total` then ends when the answer's head has come, and
    /// the body is bounded only by `idle` for each wait. At most 600 s.
    #[must_use]
    pub fn body_idle(mut self, idle: Duration) -> Self {
        self.body_idle = Some(idle.min(MAX_LIMIT));
        self
    }

    /// The request for the HTTP stack, with the host and the length set. HTTP/1.1 wants
    /// the path in the first line and the host in a header; HTTP/2 takes both from the URL.
    /// The body is shared, so a second message for another connection costs little.
    pub(crate) fn message(&self, target: &Target, h1: bool) -> Result<http::Request<Full<Bytes>>, Error> {
        if self.body.len() > MAX_REQUEST_BODY {
            return Err(Error::new(Kind::TooLarge, "the request body is too large"));
        }
        let url = if h1 { target.path.clone() } else { format!("{}{}", target.origin(), target.path) };
        let uri: http::Uri = url
            .parse()
            .map_err(|_| Error::new(Kind::Refused, "the URL is not valid"))?;
        let length = HeaderValue::from(self.body.len());
        let mut builder = http::Request::builder().method(self.method.clone()).uri(uri);
        let headers = builder.headers_mut().ok_or(Error::new(Kind::Refused, "the request is not valid"))?;
        if h1 {
            let host = HeaderValue::from_str(&target.authority()).map_err(|_| Error::new(Kind::Refused, "the host name is not valid"))?;
            headers.insert("host", host);
        }
        for (name, value) in &self.headers {
            headers.append(name.clone(), value.clone());
        }
        if !headers.contains_key("accept-encoding") {
            headers.insert("accept-encoding", HeaderValue::from_static("identity"));
        }
        if !headers.contains_key("user-agent") {
            headers.insert("user-agent", HeaderValue::from_static("v2-client"));
        }
        headers.insert("content-length", length);
        builder
            .body(Full::new(self.body.clone()))
            .map_err(|_| Error::new(Kind::Refused, "the request is not valid"))
    }
}

impl fmt::Debug for Request {
    /// Shows the method and the URL without its query: headers and the body may hold secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.url.split('?').next().unwrap_or("");
        write!(f, "Request({} {path}, {} headers, {} body bytes)", self.method, self.headers.len(), self.body.len())
    }
}
