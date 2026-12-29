//! The body of a response, read in pieces under the whole-request time limit, or
//! under a limit for each wait when the request asked for that. When
//! the body ends, an HTTP/1.1 connection goes back to the pool. When it is dropped
//! early, the connection is closed, and an HTTP/2 stream is reset.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::body::Incoming;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::{Instant, timeout_at};

use crate::error::{Error, Kind};
use crate::host::Host;
use crate::sender::Sender;

/// What a body holds until it ends: its connection, and the slot of the host.
pub(crate) struct Lease {
    pub(crate) host: Arc<Host>,
    pub(crate) sender: Option<Sender>,
    pub(crate) permit: OwnedSemaphorePermit,
}

impl Lease {
    /// The body ended cleanly: an HTTP/1.1 connection is idle and goes back to the pool.
    fn finish(self) {
        let Self { host, sender, permit } = self;
        if let Some(sender) = sender {
            host.give_back(sender);
        }
        drop(permit);
    }
}

/// The body of a response.
pub struct Body {
    incoming: Option<Incoming>,
    lease: Option<Lease>,
    deadline: Instant,
    /// When set, each wait has this long, and `deadline` no longer counts.
    idle: Option<Duration>,
}

impl Body {
    pub(crate) const fn new(incoming: Incoming, lease: Lease, deadline: Instant, idle: Option<Duration>) -> Self {
        Self { incoming: Some(incoming), lease: Some(lease), deadline, idle }
    }

    /// The next piece of the body, or `None` at its end. Empty pieces are not
    /// returned. Each wait is bounded by the whole-request time limit, or by the
    /// request's `body_idle`.
    ///
    /// # Errors
    /// The time ran out, or the connection closed in the middle.
    pub async fn next_piece(&mut self) -> Result<Option<Bytes>, Error> {
        loop {
            let Some(incoming) = self.incoming.as_mut() else { return Ok(None) };
            let until = self.idle.map_or(self.deadline, |idle| Instant::now() + idle);
            let frame = match timeout_at(until, incoming.frame()).await {
                Err(_) => return Err(Error::new(Kind::Timeout, "the response took too long").after_send()),
                Ok(None) => {
                    self.end();
                    return Ok(None);
                }
                Ok(Some(Err(_))) => return Err(Error::new(Kind::Closed, "the connection closed during the response").after_send()),
                Ok(Some(Ok(frame))) => frame,
            };
            // Trailers are not data: they are skipped.
            if let Ok(data) = frame.into_data()
                && !data.is_empty()
            {
                return Ok(Some(data));
            }
        }
    }

    /// Reads the whole body, up to `limit` bytes.
    ///
    /// # Errors
    /// The body is larger than `limit`, or reading fails.
    pub async fn read_all(&mut self, limit: usize) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        while let Some(piece) = self.next_piece().await? {
            if out.len() + piece.len() > limit {
                return Err(Error::new(Kind::TooLarge, "the response body is larger than its limit").after_send());
            }
            out.extend_from_slice(&piece);
        }
        Ok(out)
    }

    fn end(&mut self) {
        self.incoming = None;
        if let Some(lease) = self.lease.take() {
            lease.finish();
        }
    }
}
