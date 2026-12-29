//! The functions of the commands. None of them gives the input of a job.

use v2_db_use::{Arg, Col, Fun, Function, change, clock, find, none, remove, take};

use crate::state::{DEAD, READY, RUNNING};
use crate::store::tables::*;

pub(crate) const LIST: Fun = Fun("list");
pub(crate) const REVIVE: Fun = Fun("revive");
pub(crate) const RETRY: Fun = Fun("retry");
pub(crate) const RETRY_ALL: Fun = Fun("retry_all");
pub(crate) const DROP: Fun = Fun("drop");

pub(crate) const LISTED: &[Col] = &[ID, NAME, STATE, ATTEMPT, LEFT, RUN_AT, ERROR, MESSAGE];

const A_STATES: Arg = Arg::of("states", STATE).list();
const A_MANY: Arg = Arg::int("many");
const A_ID: Arg = Arg::of("id", ID);
const A_NAME: Arg = Arg::of("name", NAME);
const A_BEFORE: Arg = Arg::of("before", FINISHED);

fn revived(step: v2_db_use::Step) -> v2_db_use::Step {
    step.set(STATE.set(i64::from(READY)))
        .set(ATTEMPT.set(0))
        .set(LEFT.set(TRIES))
        .set(RUN_AT.set(clock()))
        .set(FINISHED.set(none()))
        .set(ERROR.set(none()))
        .set(MESSAGE.set(none()))
}

pub(crate) fn functions() -> Vec<Function> {
    vec![
        Function::new(LIST, &[A_STATES, A_MANY])
            .then(find(JOBS).when(STATE.among(A_STATES)).by(MADE.desc()).limit(A_MANY))
            .gives(LISTED),
        // For a stopped saga: its job runs again whatever it ended as.
        Function::new(REVIVE, &[A_ID])
            .then(revived(change(JOBS).when(ID.eq(A_ID)).when(STATE.ne(i64::from(RUNNING)))))
            .gives_count(),
        Function::new(RETRY, &[A_ID])
            .then(revived(change(JOBS).when(ID.eq(A_ID)).when(STATE.eq(i64::from(DEAD)))))
            .gives_count(),
        Function::new(RETRY_ALL, &[A_NAME, A_BEFORE, A_MANY])
            .then(revived(
                take(JOBS, A_MANY)
                    .when(NAME.eq(A_NAME))
                    .when(STATE.eq(i64::from(DEAD)))
                    .when(FINISHED.lt(A_BEFORE)),
            ))
            .gives_count(),
        Function::new(DROP, &[A_ID])
            .then(remove(JOBS).when(ID.eq(A_ID)).when(STATE.ne(i64::from(RUNNING))))
            .gives_count(),
    ]
}
