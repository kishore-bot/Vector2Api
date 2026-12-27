//! The batches and their members. A member is one job: it keeps how that job
//! ended, so the numbers of a batch are counted from its members by an index and
//! no row is written by every job.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, change, clock, clock_plus, count, find, put, remove, take};

use crate::state::{ENDED, OPEN};
use crate::store::tables::{ASKED, DEDUPE, ERROR, FINISHED, ID, LIMITED, MADE, NAME, PERMS, STATE, TENANT, USER};

pub(crate) const BATCHES: &str = "v2_job_batches";
pub(crate) const MEMBERS: &str = "v2_job_members";

/// The batch of a member.
pub(crate) const BATCH: Col = Col::uuid("batch");
/// The place of a member in the list that was given.
pub(crate) const ITEM: Col = Col::int("item");
pub(crate) const TOTAL: Col = Col::int("total");
/// The three numbers are stored when the batch ends, and stay.
pub(crate) const DONE_COUNT: Col = Col::int("done_count");
pub(crate) const DEAD_COUNT: Col = Col::int("dead_count");
pub(crate) const DROPPED_COUNT: Col = Col::int("dropped_count");
pub(crate) const CANCELLED: Col = Col::bool("cancelled");
/// The job that runs when all have ended; "" for none.
pub(crate) const THEN: Col = Col::text("then_job");
pub(crate) const PARAM: Col = Col::text("then_param");
pub(crate) const THEN_TRIES: Col = Col::int("then_tries");
pub(crate) const THEN_PRIORITY: Col = Col::int("then_priority");
/// When the sweep last looked at the batch.
pub(crate) const LOOKED: Col = Col::time("looked");

pub(crate) const BATCH_OPEN: Fun = Fun("batch_open");
pub(crate) const BATCH_BY_KEY: Fun = Fun("batch_by_key");
pub(crate) const BATCH_GET: Fun = Fun("batch_get");
pub(crate) const BATCH_CLOSE: Fun = Fun("batch_close");
pub(crate) const BATCH_TOTALS: Fun = Fun("batch_totals");
pub(crate) const BATCH_CANCEL: Fun = Fun("batch_cancel");
pub(crate) const BATCH_STALE: Fun = Fun("batch_stale");
pub(crate) const BATCH_OLD: Fun = Fun("batch_old");
pub(crate) const BATCH_REMOVE: Fun = Fun("batch_remove");
pub(crate) const MEMBER_ADD: Fun = Fun("member_add");
pub(crate) const MEMBER_OF: Fun = Fun("member_of");
pub(crate) const MEMBER_END: Fun = Fun("member_end");
pub(crate) const MEMBERS_OPEN: Fun = Fun("members_open");
pub(crate) const MEMBER_COUNT: Fun = Fun("member_count");
pub(crate) const MEMBER_FAILED: Fun = Fun("member_failed");

const A_ID: Arg = Arg::of("id", ID);
const A_BATCH: Arg = Arg::of("batch", BATCH);
const A_NAME: Arg = Arg::of("name", NAME);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::of("user", USER);
const A_PERMS: Arg = Arg::of("permissions", PERMS);
const A_LIMITED: Arg = Arg::of("limited", LIMITED);
const A_TOTAL: Arg = Arg::of("total", TOTAL);
const A_THEN: Arg = Arg::of("then_job", THEN);
const A_PARAM: Arg = Arg::of("then_param", PARAM);
const A_TRIES: Arg = Arg::of("then_tries", THEN_TRIES);
const A_PRIORITY: Arg = Arg::of("then_priority", THEN_PRIORITY);
const A_DEDUPE: Arg = Arg::of("dedupe", DEDUPE);
const A_OWN: Arg = Arg::of("own", DEDUPE);
const A_STATE: Arg = Arg::of("state", STATE);
const A_ITEM: Arg = Arg::of("item", ITEM);
const A_ERROR: Arg = Arg::of("error", ERROR).optional();
const A_DONE: Arg = Arg::of("done", DONE_COUNT);
const A_DEAD: Arg = Arg::of("dead", DEAD_COUNT);
const A_DROPPED: Arg = Arg::of("dropped", DROPPED_COUNT);
const A_MANY: Arg = Arg::int("many");
const A_SECONDS: Arg = Arg::int("seconds");

/// The columns of a batch as it is read.
const BATCH_READ: &[Col] = &[
    ID, TENANT, USER, PERMS, LIMITED, STATE, TOTAL, DONE_COUNT, DEAD_COUNT, DROPPED_COUNT, CANCELLED, THEN,
    PARAM, THEN_TRIES, THEN_PRIORITY,
];

pub(crate) fn tables() -> [Table; 2] {
    let batches = Table::new(BATCHES, Tenant::NoTenant)
        .key(ID)
        .column(NAME)
        .column(TENANT)
        .column(USER)
        .column(PERMS)
        .column(LIMITED)
        .column(STATE)
        .column(TOTAL)
        .column_or(DONE_COUNT, 0_i64)
        .column_or(DEAD_COUNT, 0_i64)
        .column_or(DROPPED_COUNT, 0_i64)
        .column_or(CANCELLED, false)
        .column(THEN)
        .column(PARAM)
        .column(THEN_TRIES)
        .column(THEN_PRIORITY)
        .column(DEDUPE)
        .column_or(ASKED, 0_i64)
        .made_now(MADE)
        .made_now(LOOKED)
        .column(FINISHED)
        .unique(&[DEDUPE])
        .index(&[STATE, LOOKED])
        .index(&[STATE, FINISHED]);
    let members = Table::new(MEMBERS, Tenant::NoTenant)
        .key(ID)
        .column(BATCH)
        .column(ITEM)
        .column(STATE)
        .column(ERROR)
        .index(&[BATCH, STATE, ITEM]);
    [batches, members]
}

fn batches() -> Vec<Function> {
    let open = put(BATCHES, &[DEDUPE])
        .set(ID.set(A_ID))
        .set(NAME.set(A_NAME))
        .set(TENANT.set(A_TENANT))
        .set(USER.set(A_USER))
        .set(PERMS.set(A_PERMS))
        .set(LIMITED.set(A_LIMITED))
        .set(STATE.set(i64::from(OPEN)))
        .set(TOTAL.set(A_TOTAL))
        .set(THEN.set(A_THEN))
        .set(PARAM.set(A_PARAM))
        .set(THEN_TRIES.set(A_TRIES))
        .set(THEN_PRIORITY.set(A_PRIORITY))
        .set(DEDUPE.set(A_DEDUPE))
        .update(ASKED.set(ASKED.plus(1)));
    let open_args = [
        A_ID, A_NAME, A_TENANT, A_USER, A_PERMS, A_LIMITED, A_TOTAL, A_THEN, A_PARAM, A_TRIES, A_PRIORITY,
        A_DEDUPE,
    ];
    vec![
        Function::new(BATCH_OPEN, &open_args).then(open).gives(&[ID]),
        Function::new(BATCH_BY_KEY, &[A_DEDUPE])
            .then(find(BATCHES).when(DEDUPE.eq(A_DEDUPE)).limit(1))
            .gives(&[ID]),
        Function::new(BATCH_GET, &[A_ID]).then(find(BATCHES).when(ID.eq(A_ID)).limit(1)).gives(BATCH_READ),
        // Only from the state that was read, so one caller ends the batch. The
        // key is free again.
        Function::new(BATCH_CLOSE, &[A_ID, A_STATE, A_OWN])
            .then(
                change(BATCHES)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(A_STATE))
                    .set(STATE.set(i64::from(ENDED)))
                    .set(FINISHED.set(clock()))
                    .set(DEDUPE.set(A_OWN)),
            )
            .gives_count(),
        Function::new(BATCH_TOTALS, &[A_ID, A_DONE, A_DEAD, A_DROPPED])
            .then(
                change(BATCHES)
                    .when(ID.eq(A_ID))
                    .set(DONE_COUNT.set(A_DONE))
                    .set(DEAD_COUNT.set(A_DEAD))
                    .set(DROPPED_COUNT.set(A_DROPPED)),
            )
            .gives_count(),
        Function::new(BATCH_CANCEL, &[A_ID, A_STATE])
            .then(
                change(BATCHES)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(i64::from(OPEN)))
                    .set(STATE.set(A_STATE))
                    .set(CANCELLED.set(true)),
            )
            .gives_count(),
        // The batches that were not looked at for the longest.
        Function::new(BATCH_STALE, &[A_STATE, A_MANY])
            .then(take(BATCHES, A_MANY).when(STATE.eq(A_STATE)).by(LOOKED.asc()).set(LOOKED.set(clock())))
            .gives(&[ID]),
        // `seconds` is negative.
        Function::new(BATCH_OLD, &[A_SECONDS, A_MANY])
            .then(
                find(BATCHES)
                    .when(STATE.eq(i64::from(ENDED)))
                    .when(FINISHED.lt(clock_plus(A_SECONDS)))
                    .by(FINISHED.asc())
                    .limit(A_MANY),
            )
            .gives(&[ID]),
        Function::new(BATCH_REMOVE, &[A_BATCH])
            .then(remove(MEMBERS).when(BATCH.eq(A_BATCH)))
            .then(remove(BATCHES).when(ID.eq(A_BATCH)))
            .gives_count(),
    ]
}

fn members() -> Vec<Function> {
    let among = || find(MEMBERS).when(BATCH.eq(A_BATCH)).when(STATE.eq(A_STATE));
    vec![
        Function::new(MEMBER_ADD, &[A_ID, A_BATCH, A_ITEM, A_STATE])
            .then(put(MEMBERS, &[ID]).set(ID.set(A_ID)).set(BATCH.set(A_BATCH)).set(ITEM.set(A_ITEM)).set(STATE.set(A_STATE)))
            .gives(&[ID]),
        Function::new(MEMBER_OF, &[A_ID])
            .then(find(MEMBERS).when(ID.eq(A_ID)).limit(1))
            .gives(&[BATCH, STATE]),
        // Only an open member ends, so a job that runs again counts once.
        Function::new(MEMBER_END, &[A_ID, A_STATE, A_ERROR])
            .then(
                change(MEMBERS)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(i64::from(crate::state::MEMBER_OPEN)))
                    .set(STATE.set(A_STATE))
                    .set(ERROR.set(A_ERROR)),
            )
            .gives_count(),
        // The open members after a place, to look for one or to go over all.
        Function::new(MEMBERS_OPEN, &[A_BATCH, A_STATE, A_ITEM, A_MANY])
            .then(among().when(ITEM.gt(A_ITEM)).by(ITEM.asc()).limit(A_MANY))
            .gives(&[ID, ITEM]),
        Function::new(MEMBER_COUNT, &[A_BATCH, A_STATE])
            .then(count(MEMBERS).when(BATCH.eq(A_BATCH)).when(STATE.eq(A_STATE)))
            .gives_count(),
        Function::new(MEMBER_FAILED, &[A_BATCH, A_STATE, A_MANY])
            .then(among().by(ITEM.asc()).limit(A_MANY))
            .gives(&[ID, ITEM, ERROR]),
    ]
}

pub(crate) fn functions() -> Vec<Function> {
    let mut all = batches();
    all.extend(members());
    all
}
