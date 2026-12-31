//! The functions on the deliveries: making, claiming, ending, listing.

use v2_db_use::{
    Arg, Col, Fun, Function, Sign, Step, add, change, check, clock, clock_plus, count, counted, find, get, none,
    remove, take,
};

use crate::state::{DEAD, DROPPED, HELD, READY, RUNNING, WAITING};
use crate::store::tables::*;

pub(crate) const PENDING_OF: Fun = Fun("pending_of");
pub(crate) const WAITING_FOR: Fun = Fun("waiting_for");
pub(crate) const HEAD_TURN: Fun = Fun("head_turn");
pub(crate) const LAST_TURN: Fun = Fun("last_turn");
pub(crate) const BUSY_KEY: Fun = Fun("busy_key");
pub(crate) const ADD_DELIVERY: Fun = Fun("add_delivery");
pub(crate) const LOOK: Fun = Fun("look");
pub(crate) const CLAIM: Fun = Fun("claim");
pub(crate) const RENEW: Fun = Fun("renew");
pub(crate) const DONE: Fun = Fun("done");
pub(crate) const DIE: Fun = Fun("die");
pub(crate) const AGAIN: Fun = Fun("again");
pub(crate) const NEXT_HELD: Fun = Fun("next_held");
pub(crate) const PROMOTE: Fun = Fun("promote");
pub(crate) const DUE: Fun = Fun("due");
pub(crate) const EXPIRED: Fun = Fun("expired");
pub(crate) const CLEAN_DEAD: Fun = Fun("clean_dead");
pub(crate) const ONE: Fun = Fun("one");
pub(crate) const ONE_TRIES: Fun = Fun("one_tries");
pub(crate) const LIST: Fun = Fun("list");
pub(crate) const REVIVE: Fun = Fun("revive");
pub(crate) const DROP: Fun = Fun("drop_one");

/// The code of a `claim` when another worker was first.
pub(crate) const GONE: &str = "events_gone";

pub(crate) const CLAIMED: &[Col] = &[ID, EVENT, LISTENER, NAME, TENANT, KEY, DATA, DEPTH, ATTEMPT, TRIES, LEFT, MADE];
pub(crate) const LISTED: &[Col] = &[ID, NAME, LISTENER, STATE, ATTEMPT, LEFT, ERROR, MESSAGE];

const A_ID: Arg = Arg::of("id", ID);
const A_EVENT: Arg = Arg::of("event_id", EVENT);
const A_LISTENER: Arg = Arg::of("listener", LISTENER);
const A_NAMES: Arg = Arg::of("listeners", LISTENER).list();
const A_NAME: Arg = Arg::of("name", NAME);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_KEY: Arg = Arg::of("event_key", KEY);
const A_DATA: Arg = Arg::of("data", DATA);
const A_DEPTH: Arg = Arg::of("depth", DEPTH);
const A_PLACE: Arg = Arg::of("place", PLACE);
const A_STATE: Arg = Arg::of("state", STATE);
const A_STATES: Arg = Arg::of("states", STATE).list();
const A_TURN: Arg = Arg::of("turn", TURN);
const A_TRIES: Arg = Arg::of("tries", TRIES);
const A_TOKEN: Arg = Arg::of("token", TOKEN);
const A_SECONDS: Arg = Arg::int("seconds");
const A_BACK: Arg = Arg::int("tries_back");
const A_UNRAN: Arg = Arg::int("claims_back");
const A_MANY: Arg = Arg::int("many");
const A_ERROR: Arg = Arg::of("error", ERROR).optional();
const A_MESSAGE: Arg = Arg::of("message", MESSAGE).optional();
const A_BEFORE: Arg = Arg::of("before", FINISHED);

/// The running delivery of this token.
fn mine(step: Step) -> Step {
    step.when(ID.eq(A_ID)).when(STATE.eq(RUNNING)).when(TOKEN.eq(A_TOKEN))
}

fn ended(step: Step) -> Step {
    step.set(TOKEN.set(none())).set(LEASE.set(none())).set(ERROR.set(A_ERROR)).set(MESSAGE.set(A_MESSAGE))
}

fn adding() -> Function {
    let args = [A_ID, A_EVENT, A_LISTENER, A_NAME, A_TENANT, A_KEY, A_DATA, A_DEPTH, A_PLACE, A_STATE, A_TURN, A_TRIES];
    Function::new(ADD_DELIVERY, &args)
        .then(
            add(DELIVERIES)
                .set(ID.set(A_ID))
                .set(EVENT.set(A_EVENT))
                .set(LISTENER.set(A_LISTENER))
                .set(NAME.set(A_NAME))
                .set(TENANT.set(A_TENANT))
                .set(KEY.set(A_KEY))
                .set(DATA.set(A_DATA))
                .set(DEPTH.set(A_DEPTH))
                .set(PLACE.set(A_PLACE))
                .set(STATE.set(A_STATE))
                .set(TURN.set(A_TURN))
                .set(RUN_AT.set(clock()))
                .set(ATTEMPT.set(0))
                .set(TRIES.set(A_TRIES))
                .set(LEFT.set(A_TRIES)),
        )
        .gives(&[ID])
}

fn placing() -> Vec<Function> {
    vec![
        Function::new(PENDING_OF, &[A_TENANT])
            .then(count(DELIVERIES).when(TENANT.eq(A_TENANT)).when(STATE.ne(DEAD)))
            .gives_count(),
        // The part of them that waits for these receivers.
        Function::new(WAITING_FOR, &[A_TENANT, A_NAMES])
            .then(
                count(DELIVERIES)
                    .when(TENANT.eq(A_TENANT))
                    .when(LISTENER.among(A_NAMES))
                    .when(STATE.ne(DEAD)),
            )
            .gives_count(),
        Function::new(HEAD_TURN, &[A_LISTENER])
            .then(find(DELIVERIES).when(LISTENER.eq(A_LISTENER)).when(STATE.eq(READY)).by(TURN.asc()).limit(1))
            .gives(&[TURN]),
        Function::new(LAST_TURN, &[A_LISTENER, A_TENANT])
            .then(
                find(DELIVERIES)
                    .when(LISTENER.eq(A_LISTENER))
                    .when(TENANT.eq(A_TENANT))
                    .by(TURN.desc())
                    .limit(1),
            )
            .gives(&[TURN]),
        Function::new(BUSY_KEY, &[A_LISTENER, A_TENANT, A_KEY])
            .then(
                find(DELIVERIES)
                    .when(LISTENER.eq(A_LISTENER))
                    .when(TENANT.eq(A_TENANT))
                    .when(KEY.eq(A_KEY))
                    .when(STATE.ne(DEAD))
                    .limit(1),
            )
            .gives(&[ID]),
        adding(),
    ]
}

fn running() -> Vec<Function> {
    let take_one = take(DELIVERIES, 1)
        .when(ID.eq(A_ID))
        .when(STATE.eq(READY))
        .set(STATE.set(RUNNING))
        .set(TOKEN.set(A_TOKEN))
        .set(LEASE.set(clock_plus(A_SECONDS)))
        .set(ATTEMPT.set(ATTEMPT.plus(1)))
        .set(LEFT.set(LEFT.minus(1)))
        .named("job");
    vec![
        Function::new(LOOK, &[A_NAMES, A_MANY])
            .then(
                find(DELIVERIES)
                    .when(LISTENER.among(A_NAMES))
                    .when(STATE.eq(READY))
                    .by(TURN.asc())
                    .by(PLACE.asc())
                    .limit(A_MANY),
            )
            .gives(&[ID]),
        Function::new(CLAIM, &[A_ID, A_TOKEN, A_SECONDS])
            .then(take_one)
            .then(check(counted("job"), Sign::Greater, 0, GONE, "another worker has the delivery"))
            .then(get(DELIVERIES, A_ID))
            .gives(CLAIMED),
        Function::new(RENEW, &[A_ID, A_TOKEN, A_SECONDS])
            .then(mine(change(DELIVERIES)).when(LEASE.gt(clock())).set(LEASE.set(clock_plus(A_SECONDS))))
            .gives_count(),
        // A delivery that is done leaves the table.
        Function::new(DONE, &[A_ID, A_TOKEN]).then(mine(remove(DELIVERIES))).gives_count(),
        // A dead one leaves the fair turns: before all of them, so the newest live
        // turn of its tenant is found first.
        Function::new(DIE, &[A_ID, A_TOKEN, A_ERROR, A_MESSAGE])
            .then(ended(mine(change(DELIVERIES))).set(STATE.set(DEAD)).set(FINISHED.set(clock())).set(TURN.set(-1)))
            .gives_count(),
        // `tries_back` 1 gives the try back; `claims_back` 1 when nothing ran, so
        // the claim uses no free run either.
        Function::new(AGAIN, &[A_ID, A_TOKEN, A_SECONDS, A_BACK, A_UNRAN, A_ERROR, A_MESSAGE])
            .then(
                ended(mine(change(DELIVERIES)))
                    .set(STATE.set(WAITING))
                    .set(RUN_AT.set(clock_plus(A_SECONDS)))
                    .set(LEFT.set(LEFT.plus(A_BACK)))
                    .set(ATTEMPT.set(ATTEMPT.minus(A_UNRAN))),
            )
            .gives_count(),
    ]
}

fn upkeep() -> Vec<Function> {
    vec![
        Function::new(NEXT_HELD, &[A_LISTENER, A_TENANT, A_KEY])
            .then(
                find(DELIVERIES)
                    .when(LISTENER.eq(A_LISTENER))
                    .when(TENANT.eq(A_TENANT))
                    .when(KEY.eq(A_KEY))
                    .when(STATE.eq(HELD))
                    .by(PLACE.asc())
                    .limit(1),
            )
            .gives(&[ID]),
        Function::new(PROMOTE, &[A_ID])
            .then(change(DELIVERIES).when(ID.eq(A_ID)).when(STATE.eq(HELD)).set(STATE.set(READY)))
            .gives_count(),
        Function::new(DUE, &[A_MANY])
            .then(
                take(DELIVERIES, A_MANY)
                    .when(STATE.eq(WAITING))
                    .when(RUN_AT.le(clock()))
                    .by(RUN_AT.asc())
                    .set(STATE.set(READY)),
            )
            .gives_count(),
        Function::new(EXPIRED, &[A_MANY])
            .then(
                find(DELIVERIES)
                    .when(STATE.eq(RUNNING))
                    .when(LEASE.lt(clock()))
                    .by(LEASE.asc())
                    .limit(A_MANY),
            )
            .gives(&[ID, TOKEN, LISTENER, TENANT, KEY, LEFT]),
        Function::new(CLEAN_DEAD, &[A_BEFORE, A_MANY])
            .then(
                take(DELIVERIES, A_MANY)
                    .when(STATE.eq(DEAD))
                    .when(FINISHED.lt(A_BEFORE))
                    .by(FINISHED.asc())
                    .set(STATE.set(DROPPED)),
            )
            .then(remove(DELIVERIES).when(STATE.eq(DROPPED)))
            .gives_count(),
    ]
}

/// The commands `vector2 events ...`.
fn admin() -> Vec<Function> {
    vec![
        Function::new(ONE, &[A_ID])
            .then(find(DELIVERIES).when(ID.eq(A_ID)).limit(1))
            .gives(&[LISTENER, TENANT, KEY, STATE]),
        Function::new(ONE_TRIES, &[A_ID])
            .then(find(DELIVERIES).when(ID.eq(A_ID)).limit(1))
            .gives(&[ATTEMPT, LEFT]),
        Function::new(LIST, &[A_STATES, A_MANY])
            .then(find(DELIVERIES).when(STATE.among(A_STATES)).by(MADE.desc()).limit(A_MANY))
            .gives(LISTED),
        Function::new(REVIVE, &[A_ID, A_STATE])
            .then(
                change(DELIVERIES)
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(DEAD))
                    .set(STATE.set(A_STATE))
                    // A new try runs soon.
                    .set(TURN.set(0))
                    .set(ATTEMPT.set(0))
                    .set(LEFT.set(TRIES))
                    .set(FINISHED.set(none()))
                    .set(ERROR.set(none()))
                    .set(MESSAGE.set(none())),
            )
            .gives_count(),
        Function::new(DROP, &[A_ID])
            .then(remove(DELIVERIES).when(ID.eq(A_ID)).when(STATE.ne(RUNNING)))
            .gives_count(),
    ]
}

pub(crate) fn functions() -> Vec<Function> {
    let mut all = placing();
    all.extend(running());
    all.extend(upkeep());
    all.extend(admin());
    all
}
