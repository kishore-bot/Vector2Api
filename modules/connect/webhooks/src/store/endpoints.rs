//! The functions on endpoints. The tenant is added by the database module.

use v2_db_use::{Arg, Fun, Function, add, change, clock_plus, count, find, none, remove};

use crate::store::tables::*;

pub(crate) const ADD: Fun = Fun("endpoint_add");
pub(crate) const COUNT: Fun = Fun("endpoint_count");
pub(crate) const ONE: Fun = Fun("endpoint_one");
pub(crate) const ALL: Fun = Fun("endpoint_all");
pub(crate) const CHANGE: Fun = Fun("endpoint_change");
pub(crate) const ROTATE: Fun = Fun("endpoint_rotate");
pub(crate) const RENEW: Fun = Fun("endpoint_renew");
pub(crate) const REMOVE: Fun = Fun("endpoint_remove");
pub(crate) const GOOD: Fun = Fun("endpoint_good");
pub(crate) const BAD: Fun = Fun("endpoint_bad");
pub(crate) const OFF: Fun = Fun("endpoint_off");

const A_ID: Arg = Arg::of("id", ID);
const A_URL: Arg = Arg::of("url", URL);
const A_TYPES: Arg = Arg::of("types", TYPES);
const A_SECRET: Arg = Arg::of("secret", SECRET);
const A_WAS: Arg = Arg::of("was", SECRET);
const A_OLDER: Arg = Arg::of("older", OLD_SECRET).optional();
const A_OLD: Arg = Arg::of("old_secret", OLD_SECRET);
const A_UNTIL: Arg = Arg::of("old_until", OLD_UNTIL);
const A_ACTIVE: Arg = Arg::of("active", ACTIVE);
const A_ERROR: Arg = Arg::of("error", LAST_ERROR);
const A_MANY: Arg = Arg::of("many", FAILURES);
const A_SECONDS: Arg = Arg::int("seconds");

/// The columns that are read, in no special order.
const ROW: [v2_db_use::Col; 10] =
    [ID, URL, TYPES, SECRET, OLD_SECRET, OLD_UNTIL, ACTIVE, FAILURES, PAUSED_UNTIL, LAST_ERROR];

pub(crate) fn functions() -> Vec<Function> {
    vec![
        Function::new(ADD, &[A_ID, A_URL, A_TYPES, A_SECRET])
            .then(
                add(ENDPOINTS)
                    .set(ID.set(A_ID))
                    .set(URL.set(A_URL))
                    .set(TYPES.set(A_TYPES))
                    .set(SECRET.set(A_SECRET))
                    .set(OLD_SECRET.set(none()))
                    .set(OLD_UNTIL.set(none()))
                    .set(ACTIVE.set(true))
                    .set(FAILURES.set(0))
                    .set(PAUSED_UNTIL.set(none()))
                    .set(LAST_ERROR.set("")),
            )
            .gives(&[ID]),
        Function::new(COUNT, &[]).then(count(ENDPOINTS)).gives_count(),
        Function::new(ONE, &[A_ID]).then(find(ENDPOINTS).when(ID.eq(A_ID)).limit(1)).gives(&ROW),
        Function::new(ALL, &[]).then(find(ENDPOINTS).by(MADE.asc()).limit(100)).gives(&ROW),
        // A change by the owner also ends a pause.
        Function::new(CHANGE, &[A_ID, A_URL, A_TYPES, A_ACTIVE])
            .then(
                change(ENDPOINTS)
                    .when(ID.eq(A_ID))
                    .set(URL.set(A_URL))
                    .set(TYPES.set(A_TYPES))
                    .set(ACTIVE.set(A_ACTIVE))
                    .set(FAILURES.set(0))
                    .set(PAUSED_UNTIL.set(none())),
            )
            .gives_count(),
        Function::new(ROTATE, &[A_ID, A_SECRET, A_OLD, A_UNTIL])
            .then(
                // Only when the secret is still the one that was read.
                change(ENDPOINTS)
                    .when(ID.eq(A_ID))
                    .when(SECRET.eq(A_OLD))
                    .set(OLD_SECRET.set(A_OLD))
                    .set(OLD_UNTIL.set(A_UNTIL))
                    .set(SECRET.set(A_SECRET)),
            )
            .gives_count(),
        // The same secrets under the key of today.
        Function::new(RENEW, &[A_ID, A_WAS, A_SECRET, A_OLDER])
            .then(change(ENDPOINTS).when(ID.eq(A_ID)).when(SECRET.eq(A_WAS)).set(SECRET.set(A_SECRET)).set(OLD_SECRET.set(A_OLDER)))
            .gives_count(),
        Function::new(REMOVE, &[A_ID]).then(remove(ENDPOINTS).when(ID.eq(A_ID))).gives_count(),
        Function::new(GOOD, &[A_ID])
            .then(
                change(ENDPOINTS)
                    .when(ID.eq(A_ID))
                    .set(FAILURES.set(0))
                    .set(PAUSED_UNTIL.set(none()))
                    .set(LAST_ERROR.set("")),
            )
            .gives_count(),
        // Counts the failure, and pauses the endpoint from `many` in a row on.
        Function::new(BAD, &[A_ID, A_ERROR, A_MANY, A_SECONDS])
            .then(
                change(ENDPOINTS)
                    .when(ID.eq(A_ID))
                    .set(FAILURES.set(FAILURES.plus(1)))
                    .set(LAST_ERROR.set(A_ERROR)),
            )
            .then(
                change(ENDPOINTS)
                    .when(ID.eq(A_ID))
                    .when(FAILURES.ge(A_MANY))
                    .set(PAUSED_UNTIL.set(clock_plus(A_SECONDS))),
            )
            .gives_count(),
        Function::new(OFF, &[A_ID, A_ERROR])
            .then(change(ENDPOINTS).when(ID.eq(A_ID)).set(ACTIVE.set(false)).set(LAST_ERROR.set(A_ERROR)))
            .gives_count(),
    ]
}
