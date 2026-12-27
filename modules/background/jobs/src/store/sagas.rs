//! The sagas: one row for each, with the step it is at and the answers so far.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, change, clock, clock_plus, find, put, remove};

use crate::store::tables::{
    ASKED, DEDUPE, ERROR, FINISHED, ID, INPUT, LIMITED, MADE, MESSAGE, NAME, PERMS, STATE, TENANT, USER,
};

pub(crate) const SAGAS: &str = "v2_job_sagas";

/// The step names with their undos, as the class had them at the start.
pub(crate) const SHAPE: Col = Col::text("shape");
/// The answers of the steps, a JSON object by the name of the step.
pub(crate) const ANSWERS: Col = Col::text("answers");
/// The place of the step that runs or is undone.
pub(crate) const STEP: Col = Col::int("step");
/// The job of that step, and what it was made of, so it can be made again with
/// the same id.
pub(crate) const JOB: Col = Col::uuid("job");
pub(crate) const CALL: Col = Col::text("call_name");
pub(crate) const SENT: Col = Col::text("sent");
pub(crate) const JOB_TRIES: Col = Col::int("job_tries");
/// The state before it stopped for a person.
pub(crate) const WAS: Col = Col::int("was");

pub(crate) const SAGA_OPEN: Fun = Fun("saga_open");
pub(crate) const SAGA_BY_KEY: Fun = Fun("saga_by_key");
pub(crate) const SAGA_GET: Fun = Fun("saga_get");
pub(crate) const SAGA_OF_JOB: Fun = Fun("saga_of_job");
pub(crate) const SAGA_LOCK: Fun = Fun("saga_lock");
pub(crate) const SAGA_MOVE: Fun = Fun("saga_move");
pub(crate) const SAGA_END: Fun = Fun("saga_end");
pub(crate) const SAGA_STOP: Fun = Fun("saga_stop");
pub(crate) const SAGA_RESUME: Fun = Fun("saga_resume");
pub(crate) const SAGA_LIST: Fun = Fun("saga_list");
pub(crate) const SAGA_CLEAN: Fun = Fun("saga_clean");

const A_ID: Arg = Arg::of("id", ID);
const A_NAME: Arg = Arg::of("name", NAME);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::of("user", USER);
const A_PERMS: Arg = Arg::of("permissions", PERMS);
const A_LIMITED: Arg = Arg::of("limited", LIMITED);
const A_INPUT: Arg = Arg::of("input", INPUT);
const A_SHAPE: Arg = Arg::of("shape", SHAPE);
const A_ANSWERS: Arg = Arg::of("answers", ANSWERS);
const A_STATE: Arg = Arg::of("state", STATE);
const A_FROM: Arg = Arg::of("from_state", STATE);
const A_STEP: Arg = Arg::of("step", STEP);
const A_JOB: Arg = Arg::of("job", JOB);
const A_OLD: Arg = Arg::of("old_job", JOB);
const A_CALL: Arg = Arg::of("call_name", CALL);
const A_SENT: Arg = Arg::of("sent", SENT);
const A_TRIES: Arg = Arg::of("job_tries", JOB_TRIES);
const A_DEDUPE: Arg = Arg::of("dedupe", DEDUPE);
const A_OWN: Arg = Arg::of("own", DEDUPE);
const A_ERROR: Arg = Arg::of("error", ERROR).optional();
const A_MESSAGE: Arg = Arg::of("message", MESSAGE).optional();
const A_STATES: Arg = Arg::of("states", STATE).list();
const A_MANY: Arg = Arg::int("many");
const A_SECONDS: Arg = Arg::int("seconds");

const SAGA_READ: &[Col] = &[
    ID, NAME, TENANT, USER, PERMS, LIMITED, INPUT, SHAPE, ANSWERS, STATE, STEP, JOB, CALL, SENT, JOB_TRIES, WAS,
    ERROR, MESSAGE,
];

pub(crate) fn table() -> Table {
    Table::new(SAGAS, Tenant::NoTenant)
        .key(ID)
        .column(NAME)
        .column(TENANT)
        .column(USER)
        .column(PERMS)
        .column(LIMITED)
        .column(INPUT)
        .column(SHAPE)
        .column(ANSWERS)
        .column(STATE)
        .column(STEP)
        .column(JOB)
        .column(CALL)
        .column(SENT)
        .column(JOB_TRIES)
        .column_or(WAS, 0_i64)
        .column(ERROR)
        .column(MESSAGE)
        .column(DEDUPE)
        .column_or(ASKED, 0_i64)
        .made_now(MADE)
        .column(FINISHED)
        .unique(&[DEDUPE])
        .index(&[JOB])
        .index(&[STATE, MADE])
        .index(&[STATE, FINISHED])
}

fn open() -> Function {
    let args = [
        A_ID, A_NAME, A_TENANT, A_USER, A_PERMS, A_LIMITED, A_INPUT, A_SHAPE, A_ANSWERS, A_STATE, A_STEP,
        A_JOB, A_CALL, A_SENT, A_TRIES, A_DEDUPE,
    ];
    let row = put(SAGAS, &[DEDUPE])
        .set(ID.set(A_ID))
        .set(NAME.set(A_NAME))
        .set(TENANT.set(A_TENANT))
        .set(USER.set(A_USER))
        .set(PERMS.set(A_PERMS))
        .set(LIMITED.set(A_LIMITED))
        .set(INPUT.set(A_INPUT))
        .set(SHAPE.set(A_SHAPE))
        .set(ANSWERS.set(A_ANSWERS))
        .set(STATE.set(A_STATE))
        .set(STEP.set(A_STEP))
        .set(JOB.set(A_JOB))
        .set(CALL.set(A_CALL))
        .set(SENT.set(A_SENT))
        .set(JOB_TRIES.set(A_TRIES))
        .set(DEDUPE.set(A_DEDUPE))
        .update(ASKED.set(ASKED.plus(1)));
    Function::new(SAGA_OPEN, &args).then(row).gives(&[ID])
}

/// Only from the state and the job that were read, so a saga moves once.
fn moving() -> v2_db_use::Step {
    change(SAGAS).when(ID.eq(A_ID)).when(STATE.eq(A_FROM)).when(JOB.eq(A_OLD))
}

pub(crate) fn functions() -> Vec<Function> {
    vec![
        open(),
        Function::new(SAGA_BY_KEY, &[A_DEDUPE])
            .then(find(SAGAS).when(DEDUPE.eq(A_DEDUPE)).limit(1))
            .gives(&[ID]),
        Function::new(SAGA_GET, &[A_ID]).then(find(SAGAS).when(ID.eq(A_ID)).limit(1)).gives(SAGA_READ),
        Function::new(SAGA_OF_JOB, &[A_JOB]).then(find(SAGAS).when(JOB.eq(A_JOB)).limit(1)).gives(SAGA_READ),
        Function::new(SAGA_LOCK, &[A_JOB])
            .then(find(SAGAS).when(JOB.eq(A_JOB)).limit(1).lock())
            .gives(SAGA_READ),
        Function::new(SAGA_MOVE, &[A_ID, A_FROM, A_OLD, A_STATE, A_STEP, A_JOB, A_CALL, A_SENT, A_TRIES, A_ANSWERS, A_ERROR, A_MESSAGE])
            .then(
                moving()
                    .set(STATE.set(A_STATE))
                    .set(STEP.set(A_STEP))
                    .set(JOB.set(A_JOB))
                    .set(CALL.set(A_CALL))
                    .set(SENT.set(A_SENT))
                    .set(JOB_TRIES.set(A_TRIES))
                    .set(ANSWERS.set(A_ANSWERS))
                    .set(ERROR.set(A_ERROR))
                    .set(MESSAGE.set(A_MESSAGE)),
            )
            .gives_count(),
        // The key is free again.
        Function::new(SAGA_END, &[A_ID, A_FROM, A_OLD, A_STATE, A_ANSWERS, A_OWN, A_ERROR, A_MESSAGE])
            .then(
                moving()
                    .set(STATE.set(A_STATE))
                    .set(ANSWERS.set(A_ANSWERS))
                    .set(DEDUPE.set(A_OWN))
                    .set(FINISHED.set(clock()))
                    .set(ERROR.set(A_ERROR))
                    .set(MESSAGE.set(A_MESSAGE)),
            )
            .gives_count(),
        Function::new(SAGA_STOP, &[A_ID, A_FROM, A_OLD, A_STATE, A_ERROR, A_MESSAGE])
            .then(
                moving()
                    .set(STATE.set(A_STATE))
                    .set(WAS.set(A_FROM))
                    .set(ERROR.set(A_ERROR))
                    .set(MESSAGE.set(A_MESSAGE)),
            )
            .gives_count(),
        Function::new(SAGA_RESUME, &[A_ID, A_FROM, A_OLD, A_STATE])
            .then(moving().set(STATE.set(A_STATE)))
            .gives_count(),
        Function::new(SAGA_LIST, &[A_STATES, A_MANY])
            .then(find(SAGAS).when(STATE.among(A_STATES)).by(MADE.desc()).limit(A_MANY))
            .gives(SAGA_READ),
        // Ended sagas only; one that waits for a person stays. `seconds` is negative.
        Function::new(SAGA_CLEAN, &[A_STATE, A_SECONDS])
            .then(remove(SAGAS).when(STATE.eq(A_STATE)).when(FINISHED.lt(clock_plus(A_SECONDS))))
            .gives_count(),
    ]
}
