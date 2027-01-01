//! Why a token was not accepted, and why a part could not be set up.

use std::fmt;

/// A token that was not accepted. The caller learns only which of these it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The token is not good. The same for every reason.
    Unauthenticated,
    /// It was good, and only its time is over. For a request the same as above.
    RanOut,
    /// It cannot be judged now: the keys are not loaded or too old. Never a "yes".
    Unavailable,
}

/// A setting or a key that cannot be used. The text says what to change and holds
/// no secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup(pub &'static str);

impl fmt::Display for Setup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Setup {}
