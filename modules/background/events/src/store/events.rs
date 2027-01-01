//! The functions on the events and the counter: storing, giving places, reading
//! and cleaning.

use v2_db_use::{Arg, Cond, Fun, Function, add, any, change, clock, count, find, given, put, remove, take};

use crate::store::tables::*;

pub(crate) const ADD_EVENT: Fun = Fun("add_event");
pub(crate) const UNPLACED_OF: Fun = Fun("unplaced_of");
pub(crate) const LOCK: Fun = Fun("lock");
pub(crate) const NEW: Fun = Fun("new");
pub(crate) const SET_PLACE: Fun = Fun("set_place");
pub(crate) const SET_LAST: Fun = Fun("set_last");
pub(crate) const MARK: Fun = Fun("mark");
pub(crate) const AFTER: Fun = Fun("after");
pub(crate) const PLACE_OF: Fun = Fun("place_of");
pub(crate) const BACKLOG: Fun = Fun("backlog");
pub(crate) const CLEAN_EVENTS: Fun = Fun("clean_events");

const A_ID: Arg = Arg::of("id", ID);
const A_NAME: Arg = Arg::of("name", NAME);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_KEY: Arg = Arg::of("event_key", KEY);
const A_DATA: Arg = Arg::of("data", DATA);
const A_DEPTH: Arg = Arg::of("depth", DEPTH);
const A_PLACE: Arg = Arg::of("place", PLACE);
const A_COUNTER: Arg = Arg::of("counter", COUNTER_ID);
const A_LAST: Arg = Arg::of("last_place", LAST);
const A_BEFORE: Arg = Arg::of("before", MADE);
const A_MANY: Arg = Arg::int("many");
const A_SERVICE: Arg = Arg::of("service", SERVICE).optional();

/// The events of this service, and those of nobody, which are from before the app
/// was split. Without a service: all.
fn ours() -> Cond {
    given(A_SERVICE, any([SERVICE.eq(A_SERVICE), SERVICE.is_none()]))
}

pub(crate) fn functions() -> Vec<Function> {
    vec![
        Function::new(ADD_EVENT, &[A_ID, A_NAME, A_TENANT, A_KEY, A_DATA, A_DEPTH, A_SERVICE])
            .then(
                add(EVENTS)
                    .set(ID.set(A_ID))
                    .set(NAME.set(A_NAME))
                    .set(TENANT.set(A_TENANT))
                    .set(KEY.set(A_KEY))
                    .set(DATA.set(A_DATA))
                    .set(DEPTH.set(A_DEPTH))
                    .set(PLACE.set(0))
                    .set(SERVICE.set(A_SERVICE)),
            )
            .gives(&[ID]),
        Function::new(UNPLACED_OF, &[A_TENANT, A_SERVICE])
            .then(count(EVENTS).when(TENANT.eq(A_TENANT)).when(PLACE.eq(0)).when(ours()))
            .gives_count(),
        // Writes the counter row, so it is locked until the transaction ends.
        Function::new(LOCK, &[A_COUNTER])
            .then(
                put(COUNTER, &[COUNTER_ID])
                    .set(COUNTER_ID.set(A_COUNTER))
                    .set(LAST.set(0))
                    .set(SEEN.set(clock()))
                    .update(SEEN.set(clock())),
            )
            .gives(&[LAST]),
        Function::new(NEW, &[A_MANY, A_SERVICE])
            .then(find(EVENTS).when(PLACE.eq(0)).when(ours()).by(MADE.asc()).by(ID.asc()).limit(A_MANY))
            .gives(&[ID, NAME, TENANT, KEY, DATA, DEPTH, SERVICE]),
        // An event of nobody becomes one of the service that places it.
        Function::new(SET_PLACE, &[A_ID, A_PLACE, A_SERVICE])
            .then(change(EVENTS).when(ID.eq(A_ID)).set(PLACE.set(A_PLACE)).set(SERVICE.set(A_SERVICE)))
            .gives_count(),
        Function::new(SET_LAST, &[A_COUNTER, A_LAST])
            .then(change(COUNTER).when(COUNTER_ID.eq(A_COUNTER)).set(LAST.set(A_LAST)))
            .gives_count(),
        Function::new(MARK, &[A_COUNTER])
            .then(find(COUNTER).when(COUNTER_ID.eq(A_COUNTER)).limit(1))
            .gives(&[LAST]),
        // The tail: all types, all tenants.
        Function::new(AFTER, &[A_PLACE, A_MANY, A_SERVICE])
            .then(find(EVENTS).when(PLACE.gt(A_PLACE)).when(ours()).by(PLACE.asc()).limit(A_MANY))
            .gives(&[ID, NAME, TENANT, PLACE, DATA]),
        // Type and tenant in the condition: an id of another one is not found.
        Function::new(PLACE_OF, &[A_ID, A_NAME, A_TENANT, A_SERVICE])
            .then(
                find(EVENTS)
                    .when(ID.eq(A_ID))
                    .when(NAME.eq(A_NAME))
                    .when(TENANT.eq(A_TENANT))
                    .when(PLACE.gt(0))
                    .when(ours())
                    .limit(1),
            )
            .gives(&[PLACE]),
        Function::new(BACKLOG, &[A_NAME, A_TENANT, A_PLACE, A_MANY, A_SERVICE])
            .then(
                find(EVENTS)
                    .when(NAME.eq(A_NAME))
                    .when(TENANT.eq(A_TENANT))
                    .when(PLACE.gt(A_PLACE))
                    .when(ours())
                    .by(PLACE.asc())
                    .limit(A_MANY),
            )
            .gives(&[ID, PLACE, DATA]),
        // Only events that were placed, so no delivery is lost.
        Function::new(CLEAN_EVENTS, &[A_BEFORE, A_MANY])
            .then(
                take(EVENTS, A_MANY)
                    .when(PLACE.gt(0))
                    .when(MADE.lt(A_BEFORE))
                    .by(PLACE.asc())
                    .set(PLACE.set(-1_i64)),
            )
            .then(remove(EVENTS).when(PLACE.eq(-1_i64)))
            .gives_count(),
    ]
}
