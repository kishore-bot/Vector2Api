//! Keeps the values of `secrets.toml` out of logs and tracebacks.

use std::borrow::Cow;
use std::fmt::Write;
use std::sync::{PoisonError, RwLock};

pub const REDACTED: &str = "<REDACTED>";

/// Longest first, because one can be a part of another.
static HIDDEN: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// From now on `redact` replaces this value: as it is, and as a part of an
/// address. Very short ones are everywhere, so they stay.
pub fn hide(value: &str) {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    let mut hidden = HIDDEN.write().unwrap_or_else(PoisonError::into_inner);
    for form in [value.to_owned(), encoded] {
        if form.len() >= 4 && !hidden.contains(&form) {
            hidden.push(form);
        }
    }
    hidden.sort_unstable_by_key(|form| std::cmp::Reverse(form.len()));
}

/// Whether there is anything to hide.
pub fn active() -> bool {
    let hidden = HIDDEN.read().unwrap_or_else(PoisonError::into_inner);
    !hidden.is_empty()
}

pub fn redact(text: &str) -> Cow<'_, str> {
    let hidden = HIDDEN.read().unwrap_or_else(PoisonError::into_inner);
    let mut text = Cow::Borrowed(text);
    for value in hidden.iter() {
        if text.contains(value.as_str()) {
            text = Cow::Owned(text.replace(value.as_str(), REDACTED));
        }
    }
    text
}
