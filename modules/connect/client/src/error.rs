//! The error of a request. Its texts are fixed: they never carry a URL, a header,
//! a body or a key, so they can go to a log or to a client.

use std::fmt;

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The URL or the request breaks a rule of the client (scheme, address, header).
    Refused,
    /// A limit of the client is full: too many requests for one host, too many hosts.
    Busy,
    /// No connection could be made (name, address, TCP).
    Connect,
    /// The TLS handshake or the certificates failed.
    Tls,
    /// A time limit ran out: connect, first byte or the whole request.
    Timeout,
    /// The server answered with something the client cannot read.
    Protocol,
    /// A request or a response is larger than its limit.
    TooLarge,
    /// The connection closed in the middle of a request or a response.
    Closed,
}

/// An error of the client. `may_have_sent` tells the caller whether the server may
/// have received the request: a retry is safe only when it is `false`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Error {
    kind: Kind,
    sent: bool,
    message: &'static str,
}

impl Error {
    pub(crate) const fn new(kind: Kind, message: &'static str) -> Self {
        Self { kind, sent: false, message }
    }

    /// The request may have reached the server (it was written to the connection).
    pub(crate) const fn after_send(mut self) -> Self {
        self.sent = true;
        self
    }

    /// What went wrong.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// `true` when the server may have got the request. Then a retry may repeat a
    /// change, so only a request that is safe to repeat may be sent again.
    #[must_use]
    pub const fn may_have_sent(&self) -> bool {
        self.sent
    }

    /// A fixed text for the caller. It has no secret in it.
    #[must_use]
    pub const fn message(&self) -> &'static str {
        self.message
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Error({:?}, sent: {}, {})", self.kind, self.sent, self.message)
    }
}

impl std::error::Error for Error {}
