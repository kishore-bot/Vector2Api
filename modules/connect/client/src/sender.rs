//! One open connection, as the pool keeps it: HTTP/1.1 (one request at a time) or
//! HTTP/2 (many streams, cloned from one connection).

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::{http1, http2};

/// A request that could not be sent. The message comes back when the request was
/// not written, so the caller may send it again on another connection.
pub(crate) type Refused = Box<hyper::client::conn::TrySendError<http::Request<Full<Bytes>>>>;

pub(crate) enum Sender {
    H1(http1::SendRequest<Full<Bytes>>),
    H2(http2::SendRequest<Full<Bytes>>),
}

impl Sender {
    /// `true` when the connection is gone and must not be used again.
    pub(crate) fn is_closed(&self) -> bool {
        match self {
            Self::H1(sender) => sender.is_closed(),
            Self::H2(sender) => sender.is_closed(),
        }
    }

    /// Sends the request and waits for the status line. Dropping this future stops
    /// the request: HTTP/1.1 closes its connection, HTTP/2 resets its stream.
    pub(crate) async fn try_send(&mut self, message: http::Request<Full<Bytes>>) -> Result<http::Response<Incoming>, Refused> {
        match self {
            Self::H1(sender) => sender.try_send_request(message).await.map_err(Box::new),
            Self::H2(sender) => sender.try_send_request(message).await.map_err(Box::new),
        }
    }

    /// A handle to the same HTTP/2 connection. HTTP/1.1 senders cannot be cloned.
    pub(crate) fn share(&self) -> Option<Self> {
        match self {
            Self::H1(_) => None,
            Self::H2(sender) => Some(Self::H2(sender.clone())),
        }
    }

    pub(crate) const fn is_h1(&self) -> bool {
        matches!(self, Self::H1(_))
    }
}
