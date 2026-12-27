//! Why something did not work, for the web answer and for the answer to Python.
//! No fault ever holds a password, a token, a code or a key.

/// One answer for every failed login, so it does not say which part was wrong.
pub(crate) const FAILED_LOGIN: &str =
    "The username or password is wrong, or the account is locked. Try again later.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Fault {
    /// 400: what was sent cannot be read. The text says what to change.
    Unreadable(String),
    /// 422: a value breaks a rule. The text says what to change.
    Invalid(String),
    /// 401: no caller, or a token that does not count.
    Unauthorized,
    /// 400: the DPoP proof that this request needs is not there (RFC 9449).
    Proof(&'static str),
    /// 403, with a text that names no secret.
    Forbidden(&'static str),
    /// 404.
    NotFound,
    /// 409.
    Conflict(&'static str),
    /// 503: cannot be done now.
    Unavailable(&'static str),
    /// 500: the text goes to the log only.
    Internal(String),
}

impl Fault {
    pub(crate) fn invalid(text: impl Into<String>) -> Self {
        Self::Invalid(text.into())
    }

    pub(crate) fn internal(text: impl Into<String>) -> Self {
        Self::Internal(text.into())
    }

    pub(crate) fn status(&self) -> u16 {
        match self {
            Self::Unreadable(_) | Self::Proof(_) => 400,
            Self::Invalid(_) => 422,
            Self::Unauthorized => 401,
            Self::Forbidden(_) => 403,
            Self::NotFound => 404,
            Self::Conflict(_) => 409,
            Self::Unavailable(_) => 503,
            Self::Internal(_) => 500,
        }
    }

    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Unreadable(_) => "E_BAD_REQUEST",
            Self::Invalid(_) => "E_VALIDATION",
            Self::Unauthorized => "E_UNAUTHENTICATED",
            Self::Proof(_) => "invalid_dpop_proof",
            Self::Forbidden(_) => "E_FORBIDDEN",
            Self::NotFound => "E_NOT_FOUND",
            Self::Conflict(_) => "E_CONFLICT",
            Self::Unavailable(_) => "E_UNAVAILABLE",
            Self::Internal(_) => "E_INTERNAL",
        }
    }

    /// The text for the client. An internal fault says nothing about itself.
    pub(crate) fn message(&self) -> &str {
        match self {
            Self::Unreadable(text) | Self::Invalid(text) => text,
            Self::Unauthorized => "Log in first.",
            Self::Proof(text) | Self::Forbidden(text) | Self::Conflict(text) | Self::Unavailable(text) => text,
            Self::NotFound => "There is nothing here.",
            Self::Internal(_) => "The server could not do this.",
        }
    }
}
