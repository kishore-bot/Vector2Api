//! The functions of the regular work: due jobs, ended leases, slots, schedules and
//! the removal of old rows. Every one is safe to run on many workers at once.

use v2_db_use::{Arg, Fun, Function, change, clock, clock_plus, count, find, none, put, remove, take};

use crate::state::{DEAD, DROPPED, READY, RUNNING, WAITING};
use crate::store::tables::*;

pub(crate) const DUE: Fun = Fun("due");
pub(crate) const CRASHED_AGAIN: Fun = Fun("crashed_again");
pub(crate) const CRASHED_DEAD: Fun = Fun("crashed_dead");
pub(crate) const EXPIRED: Fun = Fun("expired");
pub(crate) const CLEAN: Fun = Fun("clean");
pub(crate) const UNKNOWN: Fun = Fun("unknown");
pub(crate) const STALE: Fun = Fun("stale");
pub(crate) const SLOT: Fun = Fun("slot");
pub(crate) const ACTIVE: Fun = Fun("active");
pub(crate) const SCHEDULE_PUT: Fun = Fun("schedule_put");
pub(crate) const SCHEDULE_RESET: Fun = Fun("schedule_reset");
pub(crate) const SCHEDULE_MOVE: Fun = Fun("schedule_move");

/// The error class of a job whose worker stopped.
pub(crate) const CRASHED: &str = "JobCrashed";
const CRASHED_TEXT: &str = "the lease ended: the worker stopped or was cut off";

const A_MANY: Arg = Arg::int("many");
const A_SECONDS: Arg = Arg::int("seconds");
const A_STATE: Arg = Arg::of("state", STATE);
const A_NAMES: Arg = Arg::of("names", NAME).list();
const A_NAME: Arg = Arg::of("name", NAME);
const A_SLOT: Arg = Arg::of("name", SLOT_NAME);
const A_NUMBER: Arg = Arg::of("number", NUMBER);
const A_SCHEDULE: Arg = Arg::of("name", SCHEDULE);
const A_SPEC: Arg = Arg::of("spec", SPEC);
const A_OLD: Arg = Arg::of("old", SPEC);
const A_NEXT: Arg = Arg::of("next", NEXT_AT);
const A_SEEN: Arg = Arg::of("was", NEXT_AT);
const A_BEFORE: Arg = Arg::of("before", RUN_AT);

fn expired(left: bool) -> v2_db_use::Step {
    let tries = if left { LEFT.gt(0) } else { LEFT.le(0) };
    take(JOBS, A_MANY)
        .when(STATE.eq(i64::from(RUNNING)))
        .when(LEASE.lt(clock()))
        .when(tries)
        .by(LEASE.asc())
        .set(TOKEN.set(none()))
        .set(LEASE.set(none()))
        .set(ERROR.set(CRASHED))
        .set(MESSAGE.set(CRASHED_TEXT))
}

pub(crate) fn functions() -> Vec<Function> {
    vec![
        // Delayed jobs whose time has come by the clock of the database.
        Function::new(DUE, &[A_MANY])
            .then(
                take(JOBS, A_MANY)
                    .when(STATE.eq(i64::from(WAITING)))
                    .when(RUN_AT.le(clock()))
                    .by(RUN_AT.asc())
                    .set(STATE.set(i64::from(READY))),
            )
            .gives_count(),
        Function::new(CRASHED_AGAIN, &[A_MANY, A_SECONDS])
            .then(expired(true).set(STATE.set(i64::from(WAITING))).set(RUN_AT.set(clock_plus(A_SECONDS))))
            .gives_count(),
        // The ids, so that a batch or a saga moves on in the same transaction.
        Function::new(CRASHED_DEAD, &[A_MANY])
            .then(expired(false).set(STATE.set(i64::from(DEAD))).set(FINISHED.set(clock())))
            .gives(&[ID]),
        // Only reads, so a round without such a job takes no write lock.
        Function::new(EXPIRED, &[A_MANY])
            .then(
                find(JOBS)
                    .when(STATE.eq(i64::from(RUNNING)))
                    .when(LEASE.lt(clock()))
                    .when(LEFT.le(0))
                    .limit(A_MANY),
            )
            .gives(&[ID]),
        // Finished rows older than `keep`, one block at a time. `seconds` is negative.
        Function::new(CLEAN, &[A_STATE, A_SECONDS, A_MANY])
            .then(
                take(JOBS, A_MANY)
                    .when(STATE.eq(A_STATE))
                    .when(FINISHED.lt(clock_plus(A_SECONDS)))
                    .by(FINISHED.asc())
                    .set(STATE.set(i64::from(DROPPED))),
            )
            .then(remove(JOBS).when(STATE.eq(i64::from(DROPPED))))
            .gives_count(),
        Function::new(UNKNOWN, &[A_NAMES, A_MANY])
            .then(
                find(JOBS)
                    .when(STATE.eq(i64::from(READY)))
                    .when(v2_db_use::not(NAME.among(A_NAMES)))
                    // "module/job" belongs to another module, which takes it itself.
                    .when(v2_db_use::not(NAME.contains("/")))
                    .limit(A_MANY),
            )
            .gives(&[NAME]),
        // Jobs of other modules that could run since long ago.
        Function::new(STALE, &[A_BEFORE, A_MANY])
            .then(
                find(JOBS)
                    .when(STATE.eq(i64::from(READY)))
                    .when(NAME.contains("/"))
                    .when(RUN_AT.lt(A_BEFORE))
                    .limit(A_MANY),
            )
            .gives(&[NAME]),
        Function::new(SLOT, &[A_SLOT, A_NUMBER])
            .then(put(SLOTS, &[SLOT_NAME, NUMBER]).set(SLOT_NAME.set(A_SLOT)).set(NUMBER.set(A_NUMBER)))
            .gives(&[NUMBER]),
        // Runs of one schedule that wait or run.
        Function::new(ACTIVE, &[A_NAME])
            .then(
                count(JOBS)
                    .when(v2_db_use::any([
                        STATE.eq(i64::from(WAITING)),
                        STATE.eq(i64::from(READY)),
                        STATE.eq(i64::from(RUNNING)),
                    ]))
                    .when(NAME.eq(A_NAME))
                    .when(SCHEDULED.eq(true)),
            )
            .gives_count(),
        // Adds the schedule, and gives the clock of the database with what is stored.
        Function::new(SCHEDULE_PUT, &[A_SCHEDULE, A_SPEC, A_NEXT])
            .then(
                put(SCHEDULES, &[SCHEDULE])
                    .set(SCHEDULE.set(A_SCHEDULE))
                    .set(SPEC.set(A_SPEC))
                    .set(NEXT_AT.set(A_NEXT))
                    .set(SEEN.set(clock()))
                    .update(SEEN.set(clock())),
            )
            .gives(&[SPEC, NEXT_AT, SEEN]),
        Function::new(SCHEDULE_RESET, &[A_SCHEDULE, A_OLD, A_SPEC, A_NEXT])
            .then(
                change(SCHEDULES)
                    .when(SCHEDULE.eq(A_SCHEDULE))
                    .when(SPEC.eq(A_OLD))
                    .set(SPEC.set(A_SPEC))
                    .set(NEXT_AT.set(A_NEXT)),
            )
            .gives_count(),
        // One worker moves the time on: 0 means that another one did.
        Function::new(SCHEDULE_MOVE, &[A_SCHEDULE, A_SEEN, A_NEXT])
            .then(change(SCHEDULES).when(SCHEDULE.eq(A_SCHEDULE)).when(NEXT_AT.eq(A_SEEN)).set(NEXT_AT.set(A_NEXT)))
            .gives_count(),
    ]
}
