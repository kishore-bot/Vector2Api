//! The functions on sessions, and the reading of the ended accounts.

use v2_db_use::{Arg, Fun, Function, Sign, add, check, counted, find, put, remove, take};

use super::tables::*;

pub(super) const ADD_SESSION: Fun = Fun("add_session");
pub(super) const ROTATE: Fun = Fun("rotate");
pub(super) const SESSION_DIGEST: Fun = Fun("session_digest");
pub(super) const END_SESSION: Fun = Fun("end_session");
pub(super) const NOTE_ENDED: Fun = Fun("note_ended");
pub(super) const PRUNE_SESSIONS: Fun = Fun("prune_sessions");
pub(super) const ENDED_AFTER: Fun = Fun("ended_after");
pub(super) const ENDED_SESSIONS_AFTER: Fun = Fun("ended_sessions_after");

const WHO: Arg = Arg::text("who");
const HASH: Arg = Arg::text("password");
const OLD: Arg = Arg::text("old");
const AT: Arg = Arg::int("epoch");
const SESSION: Arg = Arg::text("session");
const IDLE: Arg = Arg::int("expires");
const ENDS: Arg = Arg::int("ends");
const PROVEN: Arg = Arg::int("authenticated");
const NAMED: Arg = Arg::text("sid");
const KEPT: Arg = Arg::int("until");
const NOW: Arg = Arg::int("now");
const AFTER: Arg = Arg::text("after");
const MOST: Arg = Arg::int("most");

pub(super) fn functions() -> Vec<Function> {
    let one = |fun, args: &[Arg], step| Function::new(fun, args).then(step).gives_count();
    vec![
        Function::new(ADD_SESSION, &[SESSION, WHO, HASH, AT, IDLE, ENDS, PROVEN]).then(
            add(SESSIONS)
                .set(ID.set(SESSION))
                .set(USER_ID.set(WHO))
                .set(DIGEST.set(HASH))
                .set(EPOCH.set(AT))
                .set(EXPIRES.set(IDLE))
                .set(ENDS_AT.set(ENDS))
                .set(AUTH_AT.set(PROVEN)),
        ),
        Function::new(SESSION_DIGEST, &[SESSION])
            .then(find(SESSIONS).when(ID.eq(SESSION)).limit(1))
            .gives(&[DIGEST]),
        Function::new(ROTATE, &[SESSION, OLD, HASH, NOW, IDLE])
            .then(
                take(SESSIONS, 1)
                    .when(ID.eq(SESSION))
                    .when(DIGEST.eq(OLD))
                    .when(EXPIRES.gt(NOW))
                    .when(ENDS_AT.gt(NOW))
                    .set(DIGEST.set(HASH))
                    .set(EXPIRES.set(IDLE)),
            )
            .gives(&[USER_ID, EPOCH, ENDS_AT, AUTH_AT]),
        // Both or nothing: a session that is gone notes nothing, so a stranger who
        // sends made-up ids cannot fill the table.
        Function::new(END_SESSION, &[SESSION, NAMED, KEPT])
            .then(remove(SESSIONS).when(ID.eq(SESSION)).named("changed"))
            .then(check(counted("changed"), Sign::Greater, 0, "E_CONFLICT", "no such session"))
            .then(put(ENDED_SESSIONS, &[ID]).set(ID.set(NAMED)).set(UNTIL.set(KEPT)).update(UNTIL.set(KEPT))),
        Function::new(NOTE_ENDED, &[NAMED, KEPT])
            .then(put(ENDED_SESSIONS, &[ID]).set(ID.set(NAMED)).set(UNTIL.set(KEPT)).update(UNTIL.set(KEPT))),
        one(PRUNE_SESSIONS, &[WHO, NOW], remove(SESSIONS).when(USER_ID.eq(WHO)).when(EXPIRES.le(NOW))),
        Function::new(ENDED_AFTER, &[AFTER, NOW, MOST])
            .then(find(ENDED).when(ID.gt(AFTER)).when(UNTIL.gt(NOW)).by(ID.asc()).limit(MOST))
            .gives(&[ID, EPOCH, UNTIL]),
        Function::new(ENDED_SESSIONS_AFTER, &[AFTER, NOW, MOST])
            .then(find(ENDED_SESSIONS).when(ID.gt(AFTER)).when(UNTIL.gt(NOW)).by(ID.asc()).limit(MOST))
            .gives(&[ID, UNTIL]),
    ]
}
