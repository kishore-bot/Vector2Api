//! The functions on sessions, and the reading of the ended accounts.

use v2_db_use::{Arg, Fun, Function, add, find, remove, take};

use super::tables::*;

pub(super) const ADD_SESSION: Fun = Fun("add_session");
pub(super) const ROTATE: Fun = Fun("rotate");
pub(super) const END_SESSION: Fun = Fun("end_session");
pub(super) const PRUNE_SESSIONS: Fun = Fun("prune_sessions");
pub(super) const ENDED_AFTER: Fun = Fun("ended_after");

const WHO: Arg = Arg::text("who");
const HASH: Arg = Arg::text("password");
const OLD: Arg = Arg::text("old");
const AT: Arg = Arg::int("epoch");
const SESSION: Arg = Arg::text("session");
const ENDS: Arg = Arg::int("expires");
const NOW: Arg = Arg::int("now");
const AFTER: Arg = Arg::text("after");
const MOST: Arg = Arg::int("most");

pub(super) fn functions() -> Vec<Function> {
    let one = |fun, args: &[Arg], step| Function::new(fun, args).then(step).gives_count();
    vec![
        Function::new(ADD_SESSION, &[SESSION, WHO, HASH, AT, ENDS]).then(
            add(SESSIONS)
                .set(ID.set(SESSION))
                .set(USER_ID.set(WHO))
                .set(DIGEST.set(HASH))
                .set(EPOCH.set(AT))
                .set(EXPIRES.set(ENDS)),
        ),
        Function::new(ROTATE, &[SESSION, OLD, HASH, NOW])
            .then(
                take(SESSIONS, 1)
                    .when(ID.eq(SESSION))
                    .when(DIGEST.eq(OLD))
                    .when(EXPIRES.gt(NOW))
                    .set(DIGEST.set(HASH)),
            )
            .gives(&[USER_ID, EPOCH]),
        one(END_SESSION, &[SESSION], remove(SESSIONS).when(ID.eq(SESSION))),
        one(PRUNE_SESSIONS, &[WHO, NOW], remove(SESSIONS).when(USER_ID.eq(WHO)).when(EXPIRES.le(NOW))),
        Function::new(ENDED_AFTER, &[AFTER, NOW, MOST])
            .then(find(ENDED).when(ID.gt(AFTER)).when(UNTIL.gt(NOW)).by(ID.asc()).limit(MOST))
            .gives(&[ID, EPOCH, UNTIL]),
    ]
}
