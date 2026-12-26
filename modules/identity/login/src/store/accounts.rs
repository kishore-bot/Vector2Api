//! Accounts, their sessions, and the accounts whose sessions ended.
//!
//! Every operation that raises the epoch also writes the ended row, in the same
//! transaction. `until` is how long that row counts.

use super::{Account, Ended, Reset, Session, Step};

pub(crate) trait AccountStore {
    /// `false`: the name is taken.
    fn add_account<'a>(&'a self, account: &'a Account) -> Step<'a, bool>;
    fn account_by_name<'a>(&'a self, name: &'a str) -> Step<'a, Option<Account>>;
    fn account<'a>(&'a self, id: &'a str) -> Step<'a, Option<Account>>;
    fn accounts<'a>(&'a self, ids: &'a [String]) -> Step<'a, Vec<Account>>;
    /// A new password, if the epoch is still `epoch`. The epoch goes up.
    fn set_password<'a>(&'a self, id: &'a str, epoch: i64, password: &'a str, until: i64) -> Step<'a, bool>;
    /// The password reset, all or nothing: if the account is enabled and has
    /// `epoch`, it gets the password, the next epoch and `confirmed`, and loses
    /// every API key. Passkeys stay; they are listed. `None`: nothing changed.
    fn reset_password<'a>(
        &'a self,
        id: &'a str,
        epoch: i64,
        password: &'a str,
        until: i64,
    ) -> Step<'a, Option<Reset>>;
    /// A new hash of the same password, if the stored one is still `old`.
    fn rehash<'a>(&'a self, id: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool>;
    fn bump_epoch<'a>(&'a self, id: &'a str, epoch: i64, until: i64) -> Step<'a, bool>;
    fn set_known<'a>(&'a self, id: &'a str, old: &'a [String], new: &'a [String]) -> Step<'a, bool>;
    fn set_confirmed<'a>(&'a self, id: &'a str) -> Step<'a, bool>;
    fn set_permissions<'a>(&'a self, tenant: &'a str, id: &'a str, permissions: &'a [String]) -> Step<'a, bool>;
    fn enable<'a>(&'a self, tenant: &'a str, id: &'a str) -> Step<'a, bool>;
    /// Switches off and raises the epoch, which ends the sessions. Gives the new
    /// epoch; `None`: no such account.
    fn disable<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, Option<i64>>;
    /// The account with its sessions, keys, two-step data, passkeys and codes.
    fn delete_account<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, bool>;

    fn add_session<'a>(&'a self, session: &'a Session) -> Step<'a, ()>;
    /// Puts `new` in place of `old`, if `old` is still the hash and the session
    /// lives. Gives the user and epoch. Of two calls with one `old`, one wins.
    fn rotate_session<'a>(&'a self, id: &'a str, old: &'a str, new: &'a str, now: i64)
    -> Step<'a, Option<(String, i64)>>;
    fn end_session<'a>(&'a self, id: &'a str) -> Step<'a, ()>;
    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()>;

    /// The ended accounts that still count, by user id after `after`.
    fn ended_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<Ended>>;
}
