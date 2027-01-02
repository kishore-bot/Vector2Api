//! What a transport and an application know about each other.

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, Method};
use v2_core::{Error, Response};
use v2_core::pulse::{Pulse, Trace};
use v2_security::edge::Extra;

use crate::request::{Call, Head};
use crate::session::SessionRule;
use crate::web::{Asked, PendingEncode};

/// An answer that is ready now, or work that has to wait.
///
/// Dropping the future is how a transport cancels the work.
pub enum Reply {
    Now(Response),
    Later(Pin<Box<dyn Future<Output = Response> + Send>>),
}

/// What became of the caller of an answer that is still being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Still {
    Allowed,
    /// Only the time of the token is over. Nobody took the access away.
    RanOut,
    /// Logged out, switched off, or without the permission.
    Ended,
    /// It cannot be said now.
    Unjudged,
}

/// What a transport needs from an application.
pub trait Service: Send + Sync + 'static {
    /// Select the configured HTTP representation of a framework error.
    fn format_error(&self, response: Response) -> Response {
        response
    }

    /// The number of the wrapper of the errors of an admitted call, for those that the
    /// transport makes after it: a body that is too large or too slow, a
    /// handler that takes too long.
    fn refusal_of(&self, _call: &Call) -> u16 {
        0
    }

    /// Checks the head. The refusal in `Err` is sent without reading the body.
    fn admit(&self, head: &Head<'_>) -> Result<Call, Response>;
    /// Whether any route is a live session. Without one, no upgrade is taken.
    fn has_sessions(&self) -> bool {
        false
    }
    /// Admits the opening of a live session: all checks of a request, the
    /// website that asks, and the rule of the session.
    fn open_session(&self, _head: &Head<'_>) -> Result<(Call, Arc<SessionRule>), Response> {
        Err(Error::NotFound.into())
    }
    /// Whether the caller of an open session may still use its route. Takes no
    /// place and counts for no rate. `known`: the session was opened by a caller
    /// with a valid token.
    fn still_allowed(&self, _head: &Head<'_>, _known: bool) -> Result<(), Response> {
        Ok(())
    }
    /// The caller of an answer that is still being sent. Takes no place and counts for
    /// no rate. Asked only when the request had a caller.
    fn still_served(&self, _head: &Head<'_>) -> Still {
        Still::Allowed
    }
    /// Checks a head with a live trace. Services can add their own admission spans.
    fn admit_traced(
        &self,
        head: &Head<'_>,
        trace: &Arc<Trace>,
        _admission: Option<u16>,
    ) -> Result<Call, Response> {
        self.admit(head).map(|mut call| {
            call.trace = Some(trace.clone());
            call
        })
    }
    /// Headers for every answer that does not set them itself.
    fn default_headers(&self) -> &Extra {
        &[]
    }
    /// What the last step of an answer needs from the head of its request. None:
    /// nothing, and `finish` is not called.
    fn asked(&self, _method: &Method, _headers: &HeaderMap) -> Option<Asked> {
        None
    }
    /// The last step of an answer that goes to an HTTP client: CORS headers and
    /// compression. Work that cannot be done at once is given back; the transport
    /// waits for it, and sends the answer as it is when it cannot wait.
    fn finish(&self, _asked: Asked, _response: &mut Response) -> Option<PendingEncode> {
        None
    }
    /// Get the optional process-local request sink used by the transport.
    fn pulse(&self) -> Option<&Arc<Pulse>> {
        None
    }
    /// Checks a head before its body is read: the route, the credentials, the
    /// places and the rate limits. The values of the request come in `admit_late`.
    fn admit_early(
        &self,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response>;
    /// Reads the values of a head that `admit_early` checked, once its body is read.
    fn admit_late(
        &self,
        call: Call,
        head: &Head<'_>,
        trace: Option<&Arc<Trace>>,
        admission: Option<u16>,
    ) -> Result<Call, Response>;
    /// Whether a connection from this socket peer is a trusted proxy.
    fn trusts_proxy(&self, _peer: IpAddr) -> bool {
        false
    }
    /// Runs an admitted call. Must not block the thread.
    fn run(&self, call: Call, body: Bytes) -> Reply;
}
