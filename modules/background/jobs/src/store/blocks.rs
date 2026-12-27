//! The jobs and members of a batch, a block at a time: one call stores a whole
//! block, and a cancel takes one out in two. Every function takes the rows of
//! the jobs before those of the members, as the rest of the module locks them.

use v2_db_use::{Arg, Col, Fun, Function, add, change, find, item, now, remove};

use crate::state::{DROPPED, MEMBER_DROPPED, MEMBER_OPEN, RUNNING};
use crate::store::batches::{BATCH, ITEM, MEMBERS};
use crate::store::tables::*;

/// The most rows of one block.
pub(crate) const BLOCK: i64 = 500;

pub(crate) const ADD_BLOCK: Fun = Fun("add_block");
pub(crate) const MARK_BLOCK: Fun = Fun("mark_block");
pub(crate) const DROP_BLOCK: Fun = Fun("drop_block");

/// One job: its id, its key (the id as a text, as a batch job has no other),
/// input and turn.
const JOB_ROW: &[Col] = &[ID, DEDUPE, INPUT, TURN];
/// One member: the id of its job and its place in the list.
const MEMBER_ROW: &[Col] = &[ID, ITEM];

const A_JOBS: Arg = Arg::rows("jobs", JOB_ROW);
const A_MEMBERS: Arg = Arg::rows("members", MEMBER_ROW);
const A_NAME: Arg = Arg::of("name", NAME);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::of("user", USER);
const A_PERMS: Arg = Arg::of("permissions", PERMS);
const A_LIMITED: Arg = Arg::of("limited", LIMITED);
const A_STATE: Arg = Arg::of("state", STATE);
const A_RANK: Arg = Arg::of("rank", RANK);
const A_TRIES: Arg = Arg::int("tries");
const A_RUN_AT: Arg = Arg::of("run_at", RUN_AT);
const A_BATCH: Arg = Arg::of("batch", BATCH);
const A_IDS: Arg = Arg::of("ids", ID).list();
const A_MANY: Arg = Arg::int("many");

/// `add_block` takes the values in this order.
fn add_block() -> Function {
    let args = [
        A_JOBS, A_NAME, A_TENANT, A_USER, A_PERMS, A_LIMITED, A_STATE, A_RANK, A_TRIES, A_RUN_AT, A_MEMBERS,
        A_BATCH,
    ];
    let jobs = add(JOBS)
        .each(A_JOBS)
        .set(ID.set(item(0)))
        .set(DEDUPE.set(item(1)))
        .set(INPUT.set(item(2)))
        .set(TURN.set(item(3)))
        .set(NAME.set(A_NAME))
        .set(TENANT.set(A_TENANT))
        .set(USER.set(A_USER))
        .set(PERMS.set(A_PERMS))
        .set(LIMITED.set(A_LIMITED))
        .set(BINARY.set(false))
        .set(STATE.set(A_STATE))
        .set(RANK.set(A_RANK))
        // A value: the clock of the database, read once for the whole batch.
        .set(RUN_AT.set(A_RUN_AT))
        .set(MADE.set(now()))
        .set(ATTEMPT.set(0))
        .set(TRIES.set(A_TRIES))
        .set(LEFT.set(A_TRIES))
        .set(SCHEDULED.set(false));
    let members = add(MEMBERS)
        .each(A_MEMBERS)
        .set(ID.set(item(0)))
        .set(ITEM.set(item(1)))
        .set(BATCH.set(A_BATCH))
        .set(STATE.set(i64::from(MEMBER_OPEN)));
    Function::new(ADD_BLOCK, &args).then(jobs).then(members)
}

pub(crate) fn functions() -> Vec<Function> {
    vec![
        add_block(),
        // Marks the jobs of the block that do not run, waiting for a row that a
        // worker holds, and gives their ids.
        Function::new(MARK_BLOCK, &[A_IDS, A_MANY])
            .then(
                change(JOBS)
                    .when(ID.among(A_IDS))
                    .when(STATE.ne(i64::from(RUNNING)))
                    .set(STATE.set(i64::from(DROPPED))),
            )
            .then(find(JOBS).when(ID.among(A_IDS)).when(STATE.eq(i64::from(DROPPED))).limit(A_MANY))
            .gives(&[ID]),
        // The marked jobs, then their members. Only an open member ends.
        Function::new(DROP_BLOCK, &[A_IDS])
            .then(remove(JOBS).when(ID.among(A_IDS)).when(STATE.eq(i64::from(DROPPED))))
            .then(
                change(MEMBERS)
                    .when(ID.among(A_IDS))
                    .when(STATE.eq(i64::from(MEMBER_OPEN)))
                    .set(STATE.set(i64::from(MEMBER_DROPPED))),
            )
            .gives_count(),
    ]
}
