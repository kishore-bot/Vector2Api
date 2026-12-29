//! The errors of the module. No text holds an address or a message.

use v2_sdk::Error;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

pub(crate) fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave an answer of another form. Update that module"))
}
