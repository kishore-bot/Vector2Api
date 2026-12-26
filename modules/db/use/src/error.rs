//! Why the database said no, for a module that wants to react to it.

use v2_db::failure::{IN_USE, SLOW};
use v2_sdk::Error;

/// The kind of a refusal or fault of a database call, from its code. The database
/// text itself is only in the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// `E_CONFLICT`: a unique value is there already, or a `check` of the module
    /// said so. A unique rule that the models do not know (an index made by hand)
    /// is told this way too.
    Conflict,
    /// Other rows still point to the row. Only a store that is
    /// [`crate::Store::telling`] says it; else it is `Conflict`.
    InUse,
    /// `E_NOT_FOUND`: no row with this key, or a link to no row of this tenant.
    NotFound,
    /// `E_UNAVAILABLE`: no connection in time, or a lost race or a deadlock. The
    /// work was not done; try again later.
    Busy,
    /// A statement took too long. Trying again may take as long. Only a
    /// [`crate::Store::telling`] store says it; else it is `Busy`.
    Slow,
    /// `E_VALIDATION`: a value does not have the form of its column.
    Invalid,
    /// Anything else: a `check` with its own code, or a fault of the program.
    Other,
}

/// The reason of an error of [`crate::Store`].
#[must_use]
pub fn reason(error: &Error) -> Reason {
    match error.code() {
        IN_USE => Reason::InUse,
        "E_CONFLICT" => Reason::Conflict,
        "E_NOT_FOUND" => Reason::NotFound,
        SLOW => Reason::Slow,
        "E_UNAVAILABLE" => Reason::Busy,
        "E_VALIDATION" => Reason::Invalid,
        _ => Reason::Other,
    }
}

/// The error as a web client may get it. Call it before the error of a
/// [`crate::Store::telling`] store leaves the module: the engine does not know the
/// finer codes and would answer 400 for them. Every other error is unchanged.
#[must_use]
pub fn public(error: Error) -> Error {
    match error.code() {
        IN_USE => Error::refused("E_CONFLICT", error.message()),
        SLOW => Error::refused("E_UNAVAILABLE", error.message()),
        _ => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_comes_from_the_code_and_public_gives_the_web_code() {
        for (code, why, web) in [
            (IN_USE, Reason::InUse, "E_CONFLICT"),
            (SLOW, Reason::Slow, "E_UNAVAILABLE"),
            ("E_CONFLICT", Reason::Conflict, "E_CONFLICT"),
            ("E_UNAVAILABLE", Reason::Busy, "E_UNAVAILABLE"),
        ] {
            let error = Error::refused(code, "text");
            assert_eq!(reason(&error), why);
            assert_eq!(public(error).code(), web);
        }
    }
}
