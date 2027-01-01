//! Accounts, their sessions, and the accounts whose sessions ended.
//!
//! Every operation that raises the epoch also writes the ended row, in the same
//! transaction. `until` is how long that row counts.

use crate::members::Memberships;
use super::{Account, Cleared, Ended, EndedSession, Reset, Rotated, Session, Step, Stopped};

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
    /// The stored roles go in the same step (`members`).
    fn disable<'a>(
        &'a self,
        tenant: &'a str,
        id: &'a str,
        until: i64,
        members: Option<&'a dyn Memberships>,
    ) -> Step<'a, Option<i64>>;
    /// The account with its sessions, keys, two-step data, passkeys and codes.
    fn delete_account<'a>(
        &'a self,
        tenant: &'a str,
        id: &'a str,
        until: i64,
        members: Option<&'a dyn Memberships>,
    ) -> Step<'a, bool>;

    /// An admin switches two-step login off, all or nothing: the secret and the
    /// recovery codes go and the epoch goes up, also for an account that is off.
    /// `None`: no such account of this tenant.
    fn stop_two_step<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, Option<Stopped>>;
    /// An admin removes every passkey, all or nothing with the end of the
    /// sessions. `None`: no such account of this tenant.
    fn remove_passkeys<'a>(&'a self, tenant: &'a str, id: &'a str, until: i64) -> Step<'a, Option<Cleared>>;

    fn add_session<'a>(&'a self, session: &'a Session) -> Step<'a, ()>;
    /// The stored hash of the newest refresh token of a session, and after a point
    /// the key that the session is bound to (`flows/session.rs`).
    fn session_digest<'a>(&'a self, id: &'a str) -> Step<'a, Option<String>>;
    /// Puts `new` in place of `old` and moves the idle end to `idle`, if `old` is
    /// still the hash and the session lives. Of two calls with one `old`, one wins.
    fn rotate_session<'a>(
        &'a self,
        id: &'a str,
        old: &'a str,
        new: &'a str,
        now: i64,
        idle: i64,
    ) -> Step<'a, Option<Rotated>>;
    /// Removes the session and, in the same transaction, notes `sid` as ended until
    /// `until`. `false`: there was no such session, and nothing is noted.
    fn end_session<'a>(&'a self, id: &'a str, sid: &'a str, until: i64) -> Step<'a, bool>;
    /// Notes `sid` as ended until `until`, for a grant of the module `oauth`, whose row
    /// is not here.
    fn note_ended<'a>(&'a self, sid: &'a str, until: i64) -> Step<'a, ()>;
    fn prune_sessions<'a>(&'a self, user: &'a str, now: i64) -> Step<'a, ()>;

    /// The ended accounts that still count, by user id after `after`.
    fn ended_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<Ended>>;
    fn ended_sessions_after<'a>(&'a self, after: &'a str, now: i64, most: i64) -> Step<'a, Vec<EndedSession>>;
}
