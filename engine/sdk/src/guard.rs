//! Panics stay inside the module. Every function that the engine calls runs
//! through these, so a panic becomes an answer and never crosses the C boundary.

use std::panic::{self, AssertUnwindSafe};

use crate::error::Error;

/// Runs `f`. A panic becomes a `PANICKED` error.
pub(crate) fn catch<T>(f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    match panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => Err(Error::panicked(payload.as_ref())),
    }
}
