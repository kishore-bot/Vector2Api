//! How a protocol other than plain HTTP joins a TCP listener.
//!
//! The engine keeps the socket, the limits, the admission and the counters. A
//! protocol only translates. No type of hyper, h3 or tokio is part of this.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use http::request::Parts as RequestHead;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use v2_core::Response;
use v2_core::pulse::Outcome;

pub use crate::session::{Session, SessionReply};
pub use crate::tcp::Exchange;

pub type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The protocols of one listener, chosen at startup. Without any, a request
/// pays for one look at an empty list.
#[derive(Clone, Default)]
pub struct Protocols {
    pub calls: Vec<Arc<dyn CallProtocol>>,
    pub upgrades: Vec<Arc<dyn UpgradeProtocol>>,
}

/// Calls that travel inside normal HTTP requests, such as gRPC and GraphQL.
pub trait CallProtocol: Send + Sync {
    /// Whether this request is meant for the protocol. Asked for every request.
    fn takes(&self, head: &RequestHead) -> bool;

    /// The answer when the engine itself refuses or fails: 503 (full), 431
    /// (headers too large) or 500 (the protocol panicked).
    fn refuse(&self, status: StatusCode) -> Answer;

    /// Answers one request. Dropping the future cancels the work.
    fn answer<'a>(&'a self, head: RequestHead, exchange: &'a mut Exchange<'_>) -> Work<'a, Answer>;
}

/// What a protocol answers.
pub struct Answer {
    pub response: Response,
    /// How the request ended, when the status does not say it.
    pub outcome: Option<Outcome>,
    /// For a protocol that ends its answers with trailers.
    pub end: Option<End>,
}

/// Called once, after the last byte of an answer. Gives the trailers and how
/// the request ended.
pub type End = Box<dyn FnOnce(Ending) -> (HeaderMap, Outcome) + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Everything was sent.
    Whole,
    /// The source of the parts failed.
    Failed,
    /// The deadline of the request came first. The rest was not sent.
    Deadline,
}

impl From<Response> for Answer {
    fn from(response: Response) -> Self {
        Self {
            response,
            outcome: None,
            end: None,
        }
    }
}

/// The body of a request could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    /// The client left.
    Gone,
    TooLarge,
    /// Trailers, or a length that is not true.
    Invalid,
    Deadline,
}

/// A connection that stops being HTTP, such as WebSocket.
pub trait UpgradeProtocol: Send + Sync {
    /// Whether the `Upgrade` header of this request names the protocol.
    fn takes(&self, head: &RequestHead) -> bool;

    /// Checks the opening request. Gives the headers of the 101 answer.
    fn accept(&self, head: &RequestHead) -> Result<Vec<(HeaderName, HeaderValue)>, Response>;

    /// Runs the connection. The engine drops the future when the server stops.
    fn run<'a>(&'a self, io: Box<dyn ByteStream>, session: Session) -> Work<'a, ()>;
}

/// The bytes of an upgraded connection. A stalled write ends with an error
/// after `Limits::write_timeout`.
pub trait ByteStream: Send + Unpin {
    /// Fills the start of `buffer` and gives the count. 0 is the end.
    fn poll_read(&mut self, cx: &mut Context<'_>, buffer: &mut [u8]) -> Poll<io::Result<usize>>;
    fn poll_write(&mut self, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>>;
    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
}
