//! The errors of the module. No text holds a payment, a signature or a key.

use v2_sdk::Error;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::refused("bad_settings", message)
}

pub(crate) fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave an answer of another form. Update that module"))
}

pub(crate) fn internal(what: &str) -> Error {
    Error::failed("internal", format!("payments: {what}"))
}
