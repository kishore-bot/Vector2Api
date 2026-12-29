//! The errors of this module. None holds a value of a person.

use v2_sdk::Error;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message.into())
}

pub(crate) fn forbidden(message: &str) -> Error {
    Error::refused("E_FORBIDDEN", message)
}

pub(crate) fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave an answer of another form. Update vector2api"))
}
