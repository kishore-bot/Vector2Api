//! The errors of the module. No text holds a secret, a URL or a body.

use v2_sdk::Error;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", message)
}

pub(crate) fn not_found(what: &str) -> Error {
    Error::refused("E_NOT_FOUND", format!("webhooks: no such {what} in this tenant"))
}

pub(crate) fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave an answer of another form. Update that module"))
}

pub(crate) fn internal(what: &str) -> Error {
    Error::failed("internal", format!("webhooks: {what}"))
}
