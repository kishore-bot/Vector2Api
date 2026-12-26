//! The errors the callers see. Each has a code and a text that holds no key, no
//! prompt and no provider message: those go to the log only.

use v2_sdk::Error;

/// What the caller sent is wrong. The text says what to change.
pub(crate) fn refused(code: &'static str, text: impl Into<String>) -> Error {
    Error::refused(code, text)
}

/// The model provider could not be used now. The caller may retry later.
pub(crate) fn unavailable() -> Error {
    Error::refused("E_UNAVAILABLE", "the model provider could not answer; check its settings and retry later")
}

/// The provider refused the request itself (an error of the key, the model or the request).
pub(crate) fn provider_refused() -> Error {
    Error::refused("E_UNAVAILABLE", "the model provider refused the call; check its key, model and settings")
}

/// The time limit of the call ran out. The usage is charged as far as it may have run.
pub(crate) fn deadline() -> Error {
    Error::refused(
        "E_DEADLINE",
        "the model did not answer in time; check the usage before you retry",
    )
}

/// The caller's quota or budget is used up.
pub(crate) fn quota() -> Error {
    Error::refused("E_RATE_LIMIT", "the AI quota has been reached; reduce the token budget or retry later")
}

/// The budget of money is used up.
pub(crate) fn spend() -> Error {
    Error::refused("E_RATE_LIMIT", "the AI spending limit has been reached; wait for the budget reset")
}

/// Too many calls of this kind are running in this worker at once.
pub(crate) fn busy() -> Error {
    Error::refused("E_UNAVAILABLE", "too many model calls are running in this worker; try again")
}

/// A profile or a stream is not here. The text does not say whether another caller owns it.
pub(crate) fn not_found(text: &str) -> Error {
    Error::refused("E_NOT_FOUND", text)
}
