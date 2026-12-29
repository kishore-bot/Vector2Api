//! The errors that callers see. No question, argument or result is ever in one.

use v2_sdk::Error;

pub(crate) fn invalid(text: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", text)
}

pub(crate) fn forbidden(text: impl Into<String>) -> Error {
    Error::refused("E_FORBIDDEN", text)
}

pub(crate) fn conflict(text: impl Into<String>) -> Error {
    Error::refused("E_CONFLICT", text)
}

/// The same words for a run that is not there and one of somebody else.
pub(crate) fn no_run() -> Error {
    Error::refused("E_NOT_FOUND", "There is no such agent run of yours.")
}

pub(crate) fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave an answer of another form. Update that module"))
}

pub(crate) fn not_ready(text: impl Into<String>) -> Error {
    Error::failed("not_ready", format!("agents: {}", text.into()))
}
