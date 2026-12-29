//! Why an application cannot start.

use std::fmt;

/// A mistake in the code or the settings, found before anything is served. The
/// message says what to change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupError(String);

impl StartupError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// Adds where it was needed, on a line of its own.
    #[must_use]
    pub fn note(mut self, note: &str) -> Self {
        self.0.push('\n');
        self.0.push_str(note);
        self
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StartupError {}

/// `return Err(StartupError)` with a formatted message.
#[macro_export]
macro_rules! refuse {
    ($($message:tt)+) => {
        return Err($crate::StartupError::new(format!($($message)+)))
    };
}
