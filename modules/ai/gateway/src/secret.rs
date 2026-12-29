//! A key from the vault. It never prints: `Debug` shows only that it exists.

use std::fmt;

/// A value that must not reach a log, a message or a debug print.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Secret(String);

impl Secret {
    /// A provider key: visible ASCII, 1 to 4096 characters, no spaces.
    pub(crate) fn key(text: &str) -> Option<Self> {
        let fits = (1..=4096).contains(&text.len()) && text.bytes().all(|byte| (0x21..=0x7e).contains(&byte));
        fits.then(|| Self(text.to_owned()))
    }

    /// Any secret text, such as the redaction key. Its length is checked by the caller.
    pub(crate) fn text(text: &str) -> Self {
        Self(text.to_owned())
    }

    /// The text, for the one place that sends it to the provider or signs with it.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}
