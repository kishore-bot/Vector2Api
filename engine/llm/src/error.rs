//! What may go wrong with a provider. No text holds a key, a prompt or a provider's words.

use v2_sdk::Error;

/// What the caller sent is wrong. The text says what to change.
pub fn refused(code: &'static str, text: impl Into<String>) -> Error {
    Error::refused(code, text)
}

/// The model provider could not be used now. The caller may retry later.
pub fn unavailable() -> Error {
    Error::refused("E_UNAVAILABLE", "the model provider could not answer; check its settings and retry later")
}

/// The provider refused the request itself (an error of the key, the model or the request).
pub fn provider_refused() -> Error {
    Error::refused("E_UNAVAILABLE", "the model provider refused the call; check its key, model and settings")
}
