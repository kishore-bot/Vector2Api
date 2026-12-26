//! All that the module keeps. Every change that can race is ONE operation with a
//! condition on the old state, so several workers and machines agree.
//!
//! [`db::DbStore`] keeps it in the database of the app (`db/tables.rs` describes
//! the tables). The tests have their own store in memory that keeps the same
//! promises; the module never runs on it.

pub(crate) mod db;
mod records;

use std::future::Future;
use std::pin::Pin;

use v2_sdk::Error;

pub(crate) use records::{Account, Added, ApiKey, Once, Passkey, Purpose, Session, Totp};

use crate::fault::Fault;
use crate::rules::lockout::Policy;

/// Why the store could not do it. The database text is only in the log of the
/// database module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StoreError {
    /// No connection in time or a lost race: try again later.
    Busy,
    /// Anything else, with the code of the database module.
    Broken(String),
}

impl From<Error> for StoreError {
    fn from(error: Error) -> Self {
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
            StoreError::Broken(text) => Fault::Internal(format!("database: {text}")),
        }
    }
}

/// The work of one store operation. It stays on the thread of the module.
pub(crate) type Step<'a, T> = Pin<Box<dyn Future<Output = Result<T, StoreError>> + 'a>>;

/// `bool` answers: `false` means the condition did not hold, so another call was
/// first or the row is not there.
pub(crate) trait Store: Send + Sync {
    /// Loads the tables into the database module.
    fn load(&self) -> Step<'_, ()>;

    // Accounts.
    /// `false`: the name is taken.
    fn add_account<'a>(&'a self, account: &'a Account) -> Step<'a, bool>;
    fn account_by_name<'a>(&'a self, name: &'a str) -> Step<'a, Option<Account>>;
    fn account<'a>(&'a self, id: &'a str) -> Step<'a, Option<Account>>;
    fn accounts<'a>(&'a self, ids: &'a [String]) -> Step<'a, Vec<Account>>;
    /// A new password, if the epoch is still `epoch`. The epoch goes up.
    fn set_password<'a>(&'a self, id: &'a str, epoch: i64, password: &'a str) -> Step<'a, bool>;
    /// A new hash of the same password, if the stored one is still `old`.
    fn rehash<'a>(&'a self, id: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool>;
    fn bump_epoch<'a>(&'a self, id: &'a str, epoch: i64) -> Step<'a, bool>;
    fn set_known<'a>(&'a self, id: &'a str, old: &'a [String], new: &'a [String]) -> Step<'a, bool>;
    fn set_confirmed<'a>(&'a self, id: &'a str) -> Step<'a, bool>;
    fn set_permissions<'a>(&'a self, tenant: &'a str, id: &'a str, permissions: &'a [String]) -> Step<'a, bool>;
    /// Switching off also raises the epoch, which ends the sessions.
    fn set_enabled<'a>(&'a self, tenant: &'a str, id: &'a str, enabled: bool) -> Step<'a, bool>;
    /// The account with its sessions, keys, two-step data, passkeys and codes.
    fn delete_account<'a>(&'a self, tenant: &'a str, id: &'a str) -> Step<'a, bool>;

    // Sessions.
    fn add_session<'a>(&'a self, session: &'a Session) -> Step<'a, ()>;
    /// Puts `new` in place of `old`, if `old` is still the hash and the session
    /// lives. Gives the user and epoch. Of two calls with one `old`, one wins.
    fn rotate_session<'a>(&'a self, id: &'a str, old: &'a str, new: &'a str, now: i64)
    -> Step<'a, Option<(String, i64)>>;
    fn end_session<'a>(&'a self, id: &'a str) -> Step<'a, ()>;
    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()>;

    // The lock after wrong passwords and codes.
    /// Counts an attempt. `false`: locked, and nothing changed.
    fn attempt<'a>(&'a self, key: &'a str, policy: Policy, now: i64) -> Step<'a, bool>;
    /// Gives back the count of an admitted attempt, and the lock it may have set.
    fn refund<'a>(&'a self, key: &'a str) -> Step<'a, ()>;
    fn forget<'a>(&'a self, key: &'a str) -> Step<'a, ()>;

    // API keys.
    /// `false`: the user has `most` keys.
    fn add_key<'a>(&'a self, key: &'a ApiKey, most: i64) -> Step<'a, bool>;
    fn keys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<ApiKey>>;
    fn remove_key<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool>;
    /// The keys with an id after `after`, in order, at most `most`.
    fn keys_after<'a>(&'a self, after: &'a str, most: i64) -> Step<'a, Vec<ApiKey>>;

    // Two-step login.
    fn totp<'a>(&'a self, user: &'a str) -> Step<'a, Option<Totp>>;
    /// A new secret, unless two-step login is on.
    fn start_totp<'a>(&'a self, user: &'a str, sealed: &'a str) -> Step<'a, bool>;
    /// Turns it on with the secret `sealed`, and stores the recovery codes.
    fn enable_totp<'a>(&'a self, user: &'a str, sealed: &'a str, step: i64, recovery: &'a [String])
    -> Step<'a, bool>;
    /// `false`: this step or a newer one was used.
    fn use_totp_step<'a>(&'a self, user: &'a str, step: i64) -> Step<'a, bool>;
    fn use_recovery<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool>;
    fn remove_totp<'a>(&'a self, user: &'a str) -> Step<'a, ()>;

    // Codes and challenges that work once.
    /// `false`: there are `most` live ones of this user and purpose.
    fn add_code<'a>(&'a self, code: &'a Once, most: i64, now: i64) -> Step<'a, bool>;
    /// Uses the code up. One call gets it.
    fn take_code<'a>(&'a self, id: &'a str, now: i64) -> Step<'a, Option<Once>>;

    // Passkeys.
    fn add_passkey<'a>(&'a self, passkey: &'a Passkey, most: i64) -> Step<'a, Added>;
    fn passkey<'a>(&'a self, id: &'a str) -> Step<'a, Option<Passkey>>;
    fn passkeys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<Passkey>>;
    fn raise_counter<'a>(&'a self, id: &'a str, old: i64, new: i64) -> Step<'a, bool>;
    fn remove_passkey<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool>;

    /// Removes attempts that are a day old.
    fn clean(&self, now: i64) -> Step<'_, ()>;
}
