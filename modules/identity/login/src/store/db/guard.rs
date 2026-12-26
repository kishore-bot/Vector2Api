//! The check in front of every write that adds or removes a way into an account.
//! The password was proven before; a reset may have run since then.

use v2_db_use::{Arg, Fun, Function, Sign, check, get, row};

use super::tables::*;
use crate::store::CHANGED;

pub(super) const WHO: Arg = Arg::text("who");
/// The epoch of the account at the time of the proof.
pub(super) const AT: Arg = Arg::int("epoch");

const WHY: &str = "the account changed";

/// A function whose first steps lock the account row and refuse when the account
/// is off or has another epoch. A reset waits for the lock, or was first. `args`
/// must hold [`WHO`] and [`AT`].
pub(super) fn guarded(fun: Fun, args: &[Arg]) -> Function {
    Function::new(fun, args)
        .then(get(USERS, WHO).lock().named("owner"))
        .then(check(row("owner", EPOCH), Sign::Equal, AT, CHANGED, WHY))
        .then(check(row("owner", ENABLED), Sign::Equal, true, CHANGED, WHY))
}
