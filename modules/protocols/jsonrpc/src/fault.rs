//! Why a body is not a message, with the code and words for the client.

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// A body that [`crate::read`] refuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    TooLarge,
    TooDeep,
    Parse,
    Batch,
    /// Valid JSON that is not a request or a notification.
    Invalid(&'static str),
}

impl Fault {
    #[must_use]
    pub fn code(self) -> i64 {
        match self {
            Self::Parse => PARSE_ERROR,
            Self::TooLarge | Self::TooDeep | Self::Batch | Self::Invalid(_) => INVALID_REQUEST,
        }
    }

    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::TooLarge => "The request is too large. Send a smaller one.",
            Self::TooDeep => "The request is nested too deeply. Send flatter arguments.",
            Self::Parse => "Send one UTF-8 JSON message.",
            Self::Batch => "Batches are not supported. Send one message in each request.",
            Self::Invalid(message) => message,
        }
    }
}
