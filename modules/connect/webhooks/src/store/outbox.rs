//! The functions on events and deliveries.

use v2_db_use::{Arg, Col, Fun, Function, add, change, find, item, remove};

use crate::store::tables::*;

pub(crate) const EVENT_ADD: Fun = Fun("event_add");
pub(crate) const EVENT_BODY: Fun = Fun("event_body");
pub(crate) const ADD: Fun = Fun("delivery_add");
pub(crate) const ONE: Fun = Fun("delivery_one");
pub(crate) const DELIVERED: Fun = Fun("delivery_done");
pub(crate) const FAILED: Fun = Fun("delivery_failed");
pub(crate) const DEAD_ONES: Fun = Fun("delivery_dead");
pub(crate) const REVIVE: Fun = Fun("delivery_revive");
pub(crate) const EXPIRE: Fun = Fun("delivery_expire");
pub(crate) const CLEAN: Fun = Fun("delivery_clean");
pub(crate) const CLEAN_EVENTS: Fun = Fun("event_clean");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_ID: Arg = Arg::of("id", ID);
const A_KIND: Arg = Arg::of("kind", KIND);
const A_BODY: Arg = Arg::of("body", BODY);
const A_PERSON: Arg = Arg::of("person", PERSON).optional();
const A_EVENT: Arg = Arg::of("event", EVENT);
const A_TRIES: Arg = Arg::of("tries", TRIES);
const A_NEXT: Arg = Arg::of("next_tries", TRIES);
const A_STATE: Arg = Arg::of("state", STATE);
const A_STATUS: Arg = Arg::of("status", STATUS);
const A_ERROR: Arg = Arg::of("error", LAST_ERROR);
const A_TIME: Arg = Arg::of("time", MADE);
const A_MANY: Arg = Arg::int("many");

/// One new delivery: its id and the endpoint it goes to.
const DELIVERY: &[Col] = &[ID, ENDPOINT];
const A_DELIVERIES: Arg = Arg::rows("deliveries", DELIVERY);

const ROW: [v2_db_use::Col; 8] = [ID, ENDPOINT, EVENT, TRIES, STATE, STATUS, LAST_ERROR, MADE];

pub(crate) fn functions() -> Vec<Function> {
    vec![
        Function::new(EVENT_ADD, &[A_TENANT, A_ID, A_KIND, A_BODY, A_PERSON])
            .then(
                add(EVENTS)
                    .set(TENANT.set(A_TENANT))
                    .set(ID.set(A_ID))
                    .set(KIND.set(A_KIND))
                    .set(BODY.set(A_BODY))
                    .set(PERSON.set(A_PERSON)),
            )
            .gives(&[ID]),
        Function::new(EVENT_BODY, &[A_TENANT, A_ID])
            .then(find(EVENTS).when(TENANT.eq(A_TENANT)).when(ID.eq(A_ID)).limit(1))
            .gives(&[BODY]),
        // The deliveries of one event, one for each endpoint that listens.
        Function::new(ADD, &[A_TENANT, A_EVENT, A_DELIVERIES])
            .then(
                add(DELIVERIES)
                    .each(A_DELIVERIES)
                    .set(TENANT.set(A_TENANT))
                    .set(ID.set(item(0)))
                    .set(ENDPOINT.set(item(1)))
                    .set(EVENT.set(A_EVENT))
                    .set(TRIES.set(0))
                    .set(STATE.set(WAITING))
                    .set(STATUS.set(0))
                    .set(LAST_ERROR.set("")),
            ),
        Function::new(ONE, &[A_TENANT, A_ID])
            .then(find(DELIVERIES).when(TENANT.eq(A_TENANT)).when(ID.eq(A_ID)).limit(1))
            .gives(&ROW),
        Function::new(DELIVERED, &[A_TENANT, A_ID, A_TRIES, A_STATUS])
            .then(
                change(DELIVERIES)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .when(TRIES.eq(A_TRIES))
                    .when(STATE.eq(WAITING))
                    .set(STATE.set(DONE))
                    .set(STATUS.set(A_STATUS))
                    .set(LAST_ERROR.set("")),
            )
            .gives_count(),
        // A count of 0: another run of this try recorded first.
        Function::new(FAILED, &[A_TENANT, A_ID, A_TRIES, A_NEXT, A_STATE, A_STATUS, A_ERROR])
            .then(
                change(DELIVERIES)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .when(TRIES.eq(A_TRIES))
                    .when(STATE.eq(WAITING))
                    .set(TRIES.set(A_NEXT))
                    .set(STATE.set(A_STATE))
                    .set(STATUS.set(A_STATUS))
                    .set(LAST_ERROR.set(A_ERROR)),
            )
            .gives_count(),
        Function::new(DEAD_ONES, &[A_TENANT, A_MANY])
            .then(
                find(DELIVERIES)
                    .when(TENANT.eq(A_TENANT))
                    .when(STATE.eq(DEAD))
                    .by(MADE.desc())
                    .limit(A_MANY),
            )
            .gives(&ROW),
        // A new age too, or an old delivery would end again at once.
        Function::new(REVIVE, &[A_TENANT, A_ID, A_TIME])
            .then(
                change(DELIVERIES)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .when(STATE.eq(DEAD))
                    .set(STATE.set(WAITING))
                    .set(TRIES.set(0))
                    .set(MADE.set(A_TIME)),
            )
            .gives_count(),
        // Waiting ones whose job was lost, so that no one waits for ever unseen.
        Function::new(EXPIRE, &[A_TIME])
            .then(
                change(DELIVERIES)
                    .when(STATE.eq(WAITING))
                    .when(MADE.lt(A_TIME))
                    .set(STATE.set(DEAD))
                    .set(LAST_ERROR.set("not delivered in time")),
            )
            .gives_count(),
        Function::new(CLEAN, &[A_TIME])
            .then(remove(DELIVERIES).when(STATE.ne(WAITING)).when(MADE.lt(A_TIME)))
            .gives_count(),
        Function::new(CLEAN_EVENTS, &[A_TIME]).then(remove(EVENTS).when(MADE.lt(A_TIME))).gives_count(),
    ]
}
