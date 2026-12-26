//! The lock after wrong passwords, and API keys.

use super::{ApiKey, Step};
use crate::rules::lockout::Policy;

pub(crate) trait KeyStore {
    /// Counts an attempt. `false`: locked, and nothing changed.
    fn attempt<'a>(&'a self, key: &'a str, policy: Policy, now: i64) -> Step<'a, bool>;
    /// Gives back the count of an admitted attempt, and the lock it may have set.
    fn refund<'a>(&'a self, key: &'a str) -> Step<'a, ()>;
    fn forget<'a>(&'a self, key: &'a str) -> Step<'a, ()>;

    /// Stores a key if the account is enabled and still has `epoch`, else
    /// `Changed`. `false`: the user has `most` keys.
    fn add_key<'a>(&'a self, key: &'a ApiKey, epoch: i64, most: i64) -> Step<'a, bool>;
    fn keys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<ApiKey>>;
    fn remove_key<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool>;
    /// All keys of the user. Gives how many there were.
    fn remove_keys<'a>(&'a self, user: &'a str) -> Step<'a, i64>;
    /// The keys with an id after `after`, in order, at most `most`.
    fn keys_after<'a>(&'a self, after: &'a str, most: i64) -> Step<'a, Vec<ApiKey>>;
}
