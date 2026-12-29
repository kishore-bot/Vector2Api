//! Why a call is refused.

use v2_db_use::{Reason, reason};
use v2_sdk::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Forbidden(String),
    Conflict(String),
    NotFound(String),
    Invalid(String),
    /// The database or the engine cannot answer now. Never a yes.
    Unavailable(String),
    /// A fault of the program. Its text goes to the log only.
    Internal(String),
}

impl Fault {
    pub(crate) fn forbidden(text: impl Into<String>) -> Self {
        Self::Forbidden(text.into())
    }

    pub(crate) fn invalid(text: impl Into<String>) -> Self {
        Self::Invalid(text.into())
    }

    pub(crate) fn error(&self) -> Error {
        match self {
            Self::Forbidden(text) => Error::refused("E_FORBIDDEN", text),
            Self::Conflict(text) => Error::refused("E_CONFLICT", text),
            Self::NotFound(text) => Error::refused("E_NOT_FOUND", text),
            Self::Invalid(text) => Error::refused("E_VALIDATION", text),
            Self::Unavailable(text) => Error::refused("E_UNAVAILABLE", text),
            Self::Internal(_) => Error::failed("internal", "roles: an internal error; see the log"),
        }
    }
}

impl From<Error> for Fault {
    fn from(error: Error) -> Self {
        match reason(&error) {
            Reason::Conflict | Reason::InUse => Self::Conflict("the roles were changed at the same time. Try again".into()),
            Reason::Busy | Reason::Slow => Self::Unavailable("the roles cannot be read or changed now. Try again".into()),
            Reason::NotFound | Reason::Invalid | Reason::Other => Self::Internal(format!("{error:?}")),
        }
    }
}
