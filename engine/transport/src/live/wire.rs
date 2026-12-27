//! What a transport does for one session. Frames and bytes are its own.

use bytes::Bytes;
use v2_runtime::Frame;

use super::close::End;

/// What came from the client.
pub(crate) enum Got {
    Message { body: Bytes, text: bool },
    Pong(Bytes),
    /// A ping whose answer is queued: `flush` sends it.
    Ping,
    /// The client ended the session.
    Closed,
    /// The client broke the rules: close with this code.
    Wrong(u16),
    /// The connection is gone.
    Gone,
}

/// The message could not be sent: the connection is gone.
pub(crate) struct Lost;

pub(crate) trait Wire: Send {
    /// The next thing from the client. A dropped future loses nothing.
    fn next(&mut self) -> impl Future<Output = Got> + Send;
    fn flush(&mut self) -> impl Future<Output = Result<(), Lost>> + Send;
    fn send(&mut self, frame: Frame) -> impl Future<Output = Result<(), Lost>> + Send;
    /// True when a pong must come before the next ping.
    fn ping(&mut self, payload: Bytes) -> impl Future<Output = Result<bool, Lost>> + Send;
    /// Says why the session ends. The caller limits its time.
    fn close(&mut self, end: End) -> impl Future<Output = ()> + Send;
}
