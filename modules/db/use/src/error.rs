//! Why the database said no, for a module that wants to react to it.

use v2_sdk::Error;

/// The kind of a refusal or fault of a database call, from its code. The database
/// text itself is only in the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// `E_CONFLICT`: a unique value is there already (`Taken`), or other rows
    /// still point to the row (`InUse`).
    Conflict,
    /// `E_NOT_FOUND`: no row with this key, or a link to no row of this tenant.
    NotFound,
    /// `E_UNAVAILABLE`: no connection in time, a lost race or a deadlock
    /// (`Contended`), or a statement that took too long. Try again later.
    Busy,
    /// `E_VALIDATION`: a value does not have the form of its column.
    Invalid,
    /// Anything else: a `check` with its own code, or a fault of the program.
    Other,
}

/// The reason of an error of [`crate::Store`].
#[must_use]
pub fn reason(error: &Error) -> Reason {
    match error.code() {
        "E_CONFLICT" => Reason::Conflict,
        "E_NOT_FOUND" => Reason::NotFound,
        "E_UNAVAILABLE" => Reason::Busy,
        "E_VALIDATION" => Reason::Invalid,
        _ => Reason::Other,
    }
}
