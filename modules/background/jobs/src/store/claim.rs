//! The functions of a running job: look, claim, renew, end and try again.

use v2_db_use::{Arg, Fun, Function, Sign, Step, any, change, check, clock, clock_plus, counted, find, get, none, take};

use crate::state::{READY, RUNNING, WAITING};
use crate::store::tables::*;

pub(crate) const LOOK: Fun = Fun("look");
pub(crate) const CLAIM: Fun = Fun("claim");
pub(crate) const CLAIM_FREE: Fun = Fun("claim_free");
pub(crate) const RENEW: Fun = Fun("renew");
pub(crate) const END: Fun = Fun("end");
pub(crate) const AGAIN: Fun = Fun("again");
pub(crate) const PEEK: Fun = Fun("peek");

/// The code of a `claim` when every slot of the name is taken.
pub(crate) const FULL: &str = "jobs_full";
/// The code of a `claim` when another worker took the job first.
pub(crate) const GONE: &str = "jobs_gone";

const A_NAMES: Arg = Arg::of("names", NAME).list();
const A_MANY: Arg = Arg::int("many");
const A_ID: Arg = Arg::of("id", ID);
const A_SLOT: Arg = Arg::of("slot_name", SLOT_NAME);
const A_MOST: Arg = Arg::of("most", NUMBER);
const A_TOKEN: Arg = Arg::of("token", TOKEN);
const A_SECONDS: Arg = Arg::int("seconds");
/// The id as a text: a job that runs no longer holds its key.
const A_OWN: Arg = Arg::of("own", DEDUPE);
const A_STATE: Arg = Arg::of("state", STATE);
const A_TRIES: Arg = Arg::int("tries_back");
const A_UNRAN: Arg = Arg::int("claims_back");
const A_ERROR: Arg = Arg::of("error", ERROR).optional();
const A_MESSAGE: Arg = Arg::of("message", MESSAGE).optional();

/// The columns of a claimed job.
pub(crate) const CLAIMED: &[v2_db_use::Col] =
    &[ID, NAME, TENANT, USER, PERMS, LIMITED, INPUT, BINARY, ATTEMPT, TRIES, LEFT];

fn take_job() -> Step {
    take(JOBS, 1)
        .when(ID.eq(A_ID))
        .when(STATE.eq(i64::from(READY)))
        .set(STATE.set(i64::from(RUNNING)))
        .set(TOKEN.set(A_TOKEN))
        .set(LEASE.set(clock_plus(A_SECONDS)))
        .set(ATTEMPT.set(ATTEMPT.plus(1)))
        .set(LEFT.set(LEFT.minus(1)))
        .set(DEDUPE.set(A_OWN))
        .named("job")
}

fn free_slot() -> Step {
    change(SLOTS).when(HOLDER.eq(A_TOKEN)).set(HOLDER.set(none())).set(HELD_UNTIL.set(none()))
}

pub(crate) fn functions() -> Vec<Function> {
    let gone = || check(counted("job"), Sign::Greater, 0, GONE, "another worker has the job");
    // One of the first `most` slots that is free or whose holder let it end.
    let slot = take(SLOTS, 1)
        .when(SLOT_NAME.eq(A_SLOT))
        .when(NUMBER.lt(A_MOST))
        .when(any([HOLDER.is_none(), HELD_UNTIL.lt(clock())]))
        .by(NUMBER.asc())
        .set(HOLDER.set(A_TOKEN))
        .set(HELD_UNTIL.set(clock_plus(A_SECONDS)))
        .named("slot");
    vec![
        Function::new(PEEK, &[A_ID])
            .then(find(JOBS).when(ID.eq(A_ID)).limit(1))
            .gives(&[TRIES, LEFT]),
        // Only reads, so an idle worker takes no write lock.
        Function::new(LOOK, &[A_NAMES, A_MANY])
            .then(
                find(JOBS)
                    .when(STATE.eq(i64::from(READY)))
                    .when(NAME.among(A_NAMES))
                    .by(RANK.asc())
                    .by(TURN.asc())
                    .by(MADE.asc())
                    .limit(A_MANY),
            )
            .gives(&[ID, NAME]),
        Function::new(CLAIM, &[A_ID, A_SLOT, A_MOST, A_TOKEN, A_SECONDS, A_OWN])
            .then(slot)
            .then(check(counted("slot"), Sign::Greater, 0, FULL, "every place of this job is taken"))
            .then(take_job())
            .then(gone())
            .then(get(JOBS, A_ID))
            .gives(CLAIMED),
        // Without a slot: jobs of other modules, which limit themselves.
        Function::new(CLAIM_FREE, &[A_ID, A_TOKEN, A_SECONDS, A_OWN])
            .then(take_job())
            .then(gone())
            .then(get(JOBS, A_ID))
            .gives(CLAIMED),
        // The job first: a lost lease (`GONE`) must not keep the place of the name.
        Function::new(RENEW, &[A_ID, A_TOKEN, A_SECONDS])
            .then(
                change(JOBS)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(i64::from(RUNNING)))
                    .when(TOKEN.eq(A_TOKEN))
                    // A lease that ended is lost, even when nobody took the job yet.
                    .when(LEASE.gt(clock()))
                    .set(LEASE.set(clock_plus(A_SECONDS)))
                    .named("job"),
            )
            .then(gone())
            .then(change(SLOTS).when(HOLDER.eq(A_TOKEN)).set(HELD_UNTIL.set(clock_plus(A_SECONDS))))
            .gives_count(),
        // Done or dead. Only the holder of the token: 0 is a lost lease.
        Function::new(END, &[A_ID, A_TOKEN, A_STATE, A_ERROR, A_MESSAGE])
            .then(free_slot())
            .then(
                change(JOBS)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(i64::from(RUNNING)))
                    .when(TOKEN.eq(A_TOKEN))
                    .set(STATE.set(A_STATE))
                    .set(FINISHED.set(clock()))
                    .set(TOKEN.set(none()))
                    .set(LEASE.set(none()))
                    .set(ERROR.set(A_ERROR))
                    .set(MESSAGE.set(A_MESSAGE)),
            )
            .gives_count(),
        // Back into the queue after a pause. `tries_back` 1 gives the try back;
        // `claims_back` 1 when nothing ran, so the claim uses no free run either.
        Function::new(AGAIN, &[A_ID, A_TOKEN, A_SECONDS, A_TRIES, A_UNRAN, A_ERROR, A_MESSAGE])
            .then(free_slot())
            .then(
                change(JOBS)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(i64::from(RUNNING)))
                    .when(TOKEN.eq(A_TOKEN))
                    .set(STATE.set(i64::from(WAITING)))
                    .set(RUN_AT.set(clock_plus(A_SECONDS)))
                    .set(LEFT.set(LEFT.plus(A_TRIES)))
                    .set(ATTEMPT.set(ATTEMPT.minus(A_UNRAN)))
                    .set(TOKEN.set(none()))
                    .set(LEASE.set(none()))
                    .set(ERROR.set(A_ERROR))
                    .set(MESSAGE.set(A_MESSAGE)),
            )
            .gives_count(),
    ]
}
