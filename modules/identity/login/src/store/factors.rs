//! Two-step login, codes and challenges that work once, and passkeys.
//!
//! What adds a way in takes the `epoch` that was proven, and stores nothing
//! (`Changed`) when the account is off or has another epoch by then.

use super::{Added, Once, Passkey, Step, Totp};

pub(crate) trait FactorStore {
    fn totp<'a>(&'a self, user: &'a str) -> Step<'a, Option<Totp>>;
    /// A new secret, unless two-step login is on (`false`).
    fn start_totp<'a>(&'a self, user: &'a str, epoch: i64, sealed: &'a str) -> Step<'a, bool>;
    /// Turns it on with the secret `sealed`, which was made at this epoch, and
    /// stores the recovery codes.
    fn enable_totp<'a>(
        &'a self,
        user: &'a str,
        epoch: i64,
        sealed: &'a str,
        step: i64,
        recovery: &'a [String],
    ) -> Step<'a, bool>;
    /// `false`: this step or a newer one was used.
    fn use_totp_step<'a>(&'a self, user: &'a str, step: i64) -> Step<'a, bool>;
    /// The same secret under a new key, when `old` still stands there.
    fn reseal_totp<'a>(&'a self, user: &'a str, old: &'a str, new: &'a str) -> Step<'a, bool>;
    fn use_recovery<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool>;
    /// `false`: there was no secret.
    fn remove_totp<'a>(&'a self, user: &'a str, epoch: i64) -> Step<'a, bool>;

    /// A code of a user. `false`: there are `most` live ones of this purpose.
    fn add_code<'a>(&'a self, code: &'a Once, most: i64, now: i64) -> Step<'a, bool>;
    /// A challenge of a passkey login. An address has at most `each` live ones:
    /// its oldest go first. `false`: `most` of all addresses wait.
    fn add_login_code<'a>(&'a self, code: &'a Once, most: i64, each: usize, now: i64) -> Step<'a, bool>;
    /// Uses the code up. One call gets it.
    fn take_code<'a>(&'a self, id: &'a str, now: i64) -> Step<'a, Option<Once>>;
    /// A code that was taken for nothing works once more. `false`: it is gone.
    fn give_back_code<'a>(&'a self, id: &'a str) -> Step<'a, bool>;

    fn add_passkey<'a>(&'a self, passkey: &'a Passkey, epoch: i64, most: i64) -> Step<'a, Added>;
    fn passkey<'a>(&'a self, id: &'a str) -> Step<'a, Option<Passkey>>;
    fn passkeys_of<'a>(&'a self, user: &'a str) -> Step<'a, Vec<Passkey>>;
    /// Notes a login: the counter goes from `old` to `new` (they may be equal),
    /// and the last use is `now`. `false`: the counter is not `old`.
    fn use_passkey<'a>(&'a self, id: &'a str, old: i64, new: i64, now: i64) -> Step<'a, bool>;
    fn remove_passkey<'a>(&'a self, user: &'a str, id: &'a str) -> Step<'a, bool>;
}
