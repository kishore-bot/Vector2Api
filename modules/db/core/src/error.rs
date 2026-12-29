//! The error of decoding, checking and compiling a plan. It names the function
//! and the place, and says what to write instead. It is found at startup and
//! never in a request.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// The function and the place, for example `check_plan: plan "list" step 3`.
    pub at: String,
    /// What is wrong, and what to write instead.
    pub message: String,
}

impl Error {
    #[must_use]
    pub fn new(at: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            at: at.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.at, self.message)
    }
}

impl std::error::Error for Error {}

/// The result of the startup work.
pub type Res<T> = Result<T, Error>;
