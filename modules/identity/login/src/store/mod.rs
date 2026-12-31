//! All that the module keeps. Every change that can race is ONE operation with a
//! condition on the old state, so several workers and machines agree.
//!
//! The operations are in four traits: accounts and sessions, the lock and API
//! keys, the other ways in (two-step, codes, passkeys), and the signing keys. [`db::DbStore`] keeps
//! it all in the database of the app (`db/tables.rs` describes the tables). The
//! tests have their own store in memory that keeps the same promises; the module
//! never runs on it.

mod accounts;
pub(crate) mod db;
mod factors;
mod keys;
mod records;
mod signing;

use std::future::Future;
use std::pin::Pin;

use v2_sdk::Error;

pub(crate) use accounts::AccountStore;
pub(crate) use factors::FactorStore;
pub(crate) use keys::KeyStore;
pub(crate) use signing::{SigningKey, SigningStore};
pub(crate) use records::{Account, Added, ApiKey, Cleared, Ended, EndedSession, Once, Passkey, Purpose, Reset, Rotated, Session, Stopped, Totp};

use crate::fault::Fault;

/// The code of a `check` that failed because the account is not the one that was
/// proven any more: switched off, gone, or with a newer epoch.
pub(crate) const CHANGED: &str = "E_CHANGED";

/// Why the store could not do it. The database text is only in the log of the
/// database module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoreError {
    /// No connection in time or a lost race: try again later.
    Busy,
    /// The account changed between the proof and the write. Nothing was stored.
    Changed,
    /// Anything else, with the code of the database module.
    Broken(String),
}

impl From<Error> for StoreError {
    fn from(error: Error) -> Self {
        if error.code() == CHANGED {
            return Self::Changed;
        }
        match v2_db_use::reason(&error) {
            v2_db_use::Reason::Busy => Self::Busy,
            _ => Self::Broken(format!("{}: {}", error.code(), error.message())),
        }
    }
}

impl From<StoreError> for Fault {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Busy => Fault::Unavailable("The database is busy. Try again."),
            StoreError::Changed => Fault::Conflict("The account changed at the same moment. Try again."),
            StoreError::Broken(text) => Fault::Internal(format!("database: {text}")),
        }
    }
}

/// The work of one store operation. It stays on the thread of the module.
pub(crate) type Step<'a, T> = Pin<Box<dyn Future<Output = Result<T, StoreError>> + 'a>>;

/// `bool` answers: `false` means the condition did not hold, so another call was
/// first or the row is not there.
pub(crate) trait Store: AccountStore + KeyStore + FactorStore + SigningStore + Send + Sync {
    /// Loads the tables into the database module.
    fn load(&self) -> Step<'_, ()>;

    /// Removes one block of each: expired sessions, expired codes, and ended
    /// accounts and sessions that no access token can outlive any more.
    fn clean(&self, now: i64) -> Step<'_, ()>;

    /// Removes attempts that are a day old.
    fn clean_attempts(&self, now: i64) -> Step<'_, ()>;

    /// The open tables, for the module `userdata`; None for a store in memory.
    fn database(&self) -> Option<&v2_db_use::Store> {
        None
    }
}
