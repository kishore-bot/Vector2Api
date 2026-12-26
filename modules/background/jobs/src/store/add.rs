//! The functions that add a job.

use v2_db_use::{Arg, Fun, Function, count, find, put};

use crate::state::{READY, WAITING};
use crate::store::tables::*;

pub(crate) const ADD: Fun = Fun("add");
pub(crate) const HEAD: Fun = Fun("head");
pub(crate) const LAST: Fun = Fun("last_of_tenant");
pub(crate) const WAITING_OF: Fun = Fun("waiting_of");
pub(crate) const BY_DEDUPE: Fun = Fun("by_dedupe");

const A_ID: Arg = Arg::of("id", ID);
const A_NAME: Arg = Arg::of("name", NAME);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::of("user", USER);
const A_PERMS: Arg = Arg::of("permissions", PERMS);
const A_LIMITED: Arg = Arg::of("limited", LIMITED);
const A_INPUT: Arg = Arg::of("input", INPUT);
const A_BINARY: Arg = Arg::of("binary", BINARY);
const A_STATE: Arg = Arg::of("state", STATE);
const A_RANK: Arg = Arg::of("rank", RANK);
const A_TURN: Arg = Arg::of("turn", TURN);
const A_AFTER: Arg = Arg::int("after");
const A_TRIES: Arg = Arg::int("tries");
const A_DEDUPE: Arg = Arg::of("dedupe", DEDUPE);
const A_SCHEDULED: Arg = Arg::of("scheduled", SCHEDULED);

/// `add` takes the values in this order.
pub(crate) fn functions() -> Vec<Function> {
    let args = [
        A_ID, A_NAME, A_TENANT, A_USER, A_PERMS, A_INPUT, A_BINARY, A_STATE, A_RANK, A_TURN, A_AFTER, A_TRIES,
        A_DEDUPE, A_SCHEDULED, A_LIMITED,
    ];
    let row = put(JOBS, &[DEDUPE])
        .set(ID.set(A_ID))
        .set(NAME.set(A_NAME))
        .set(TENANT.set(A_TENANT))
        .set(USER.set(A_USER))
        .set(PERMS.set(A_PERMS))
        .set(LIMITED.set(A_LIMITED))
        .set(INPUT.set(A_INPUT))
        .set(BINARY.set(A_BINARY))
        .set(STATE.set(A_STATE))
        .set(RANK.set(A_RANK))
        .set(TURN.set(A_TURN))
        // The clock of the database, so machines do not have to agree.
        .set(RUN_AT.set(v2_db_use::clock_plus(A_AFTER)))
        .set(ATTEMPT.set(0))
        .set(TRIES.set(A_TRIES))
        .set(LEFT.set(A_TRIES))
        .set(DEDUPE.set(A_DEDUPE))
        .set(SCHEDULED.set(A_SCHEDULED))
        // The same key while one waits: the old row, locked until this
        // transaction ends, so no worker runs it before the data is visible.
        .update(ASKED.set(ASKED.plus(1)));
    let waiting = || v2_db_use::any([STATE.eq(i64::from(READY)), STATE.eq(i64::from(WAITING))]);
    vec![
        Function::new(ADD, &args).then(row).gives(&[ID]),
        Function::new(HEAD, &[A_RANK])
            .then(find(JOBS).when(STATE.eq(i64::from(READY))).when(RANK.eq(A_RANK)).by(TURN.asc()).limit(1))
            .gives(&[TURN]),
        Function::new(LAST, &[A_STATE, A_TENANT, A_RANK])
            .then(
                find(JOBS)
                    .when(STATE.eq(A_STATE))
                    .when(TENANT.eq(A_TENANT))
                    .when(RANK.eq(A_RANK))
                    .by(TURN.desc())
                    .limit(1),
            )
            .gives(&[TURN]),
        Function::new(WAITING_OF, &[A_TENANT])
            .then(count(JOBS).when(waiting()).when(TENANT.eq(A_TENANT)))
            .gives_count(),
        Function::new(BY_DEDUPE, &[A_DEDUPE]).then(find(JOBS).when(DEDUPE.eq(A_DEDUPE)).limit(1)).gives(&[ID]),
    ]
}
