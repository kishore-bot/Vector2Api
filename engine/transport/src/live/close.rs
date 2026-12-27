//! Why a session ends, and its close code. The same for every transport.

use std::time::Duration;

use http::StatusCode;

pub(crate) const NORMAL: u16 = 1000;
pub(crate) const AWAY: u16 = 1001;
pub(crate) const PROTOCOL: u16 = 1002;
pub(crate) const INVALID: u16 = 1007;
pub(crate) const TOO_BIG: u16 = 1009;
pub(crate) const FAILED: u16 = 1011;
pub(crate) const OVERLOADED: u16 = 1013;

pub(crate) enum End {
    /// Close with this code and reason.
    Code(u16, String),
    /// The client closed first.
    Peer,
    /// The connection is gone.
    Drop,
    /// The app stops.
    Stop,
}

impl End {
    pub(crate) fn code(code: u16) -> Self {
        Self::Code(code, String::new())
    }
}

/// The close code of an answer of the handler: 4403 for a 403. A failure that
/// is not meant for the client gives no detail.
pub(crate) fn code_of(status: StatusCode) -> u16 {
    match status.as_u16() {
        200..=299 => NORMAL,
        500 => FAILED,
        // Wrong input closes with 4400, though over HTTP it is a 422.
        422 => 4400,
        error @ 400..=599 => 4000 + error,
        _ => FAILED,
    }
}

/// At most this long for the close and the answer to it.
pub(crate) const PATIENCE: Duration = Duration::from_secs(2);
