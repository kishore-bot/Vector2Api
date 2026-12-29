//! The errors the callers see. No text of a document and no vector is ever in one.

use v2_sdk::Error;

pub(crate) fn invalid(text: impl Into<String>) -> Error {
    Error::refused("E_VALIDATION", text)
}

pub(crate) fn conflict(text: impl Into<String>) -> Error {
    Error::refused("E_CONFLICT", text)
}

/// A newer version, other content or a removal won. The queue ends its job on
/// this code only: a database can say E_CONFLICT for other reasons. It leaves the
/// module as E_CONFLICT ([`public`]).
pub(crate) const SUPERSEDED: &str = "rag_superseded";

pub(crate) fn superseded(text: impl Into<String>) -> Error {
    Error::refused(SUPERSEDED, text)
}

/// The error as the app gets it.
pub(crate) fn public(error: Error) -> Error {
    if error.code() == SUPERSEDED { conflict(error.message()) } else { error }
}

pub(crate) fn forbidden() -> Error {
    Error::refused("E_FORBIDDEN", "RAG needs an authenticated tenant.")
}

/// Another module gave an answer of another form.
pub(crate) fn odd(service: &str) -> Error {
    Error::failed("bad_answer", format!("{service} gave an answer of another form. Update that module"))
}
