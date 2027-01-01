//! The functions on codes and challenges that work once.

use v2_db_use::{Arg, Expr, Fun, Function, Sign, add, change, check, count, counted, find, get, put, remove, take};

use super::tables::*;

pub(super) const ADD_CODE: Fun = Fun("add_code");
pub(super) const HOLD_ADDRESS: Fun = Fun("hold_address");
pub(super) const LOGIN_CODES_OF: Fun = Fun("login_codes_of");
pub(super) const DROP_CODES: Fun = Fun("drop_codes");
pub(super) const ADD_LOGIN_CODE: Fun = Fun("add_login_code");
pub(super) const TAKE_CODE: Fun = Fun("take_code");
pub(super) const GIVE_BACK_CODE: Fun = Fun("give_back_code");

const KEY: Arg = Arg::text("key");
const NOW: Arg = Arg::int("now");
const MOST: Arg = Arg::int("most");
const WHO: Arg = Arg::text("who");
const WHICH: Arg = Arg::text("id");
const WHICH_ALL: Arg = Arg::text("ids").list();
const ENDS: Arg = Arg::int("expires");
const WHY: Arg = Arg::text("purpose");
const AT: Arg = Arg::int("epoch");
const FROM: Arg = Arg::text("address");

/// The most codes that one look at an address gives; the rest go next time.
const LOOK: i64 = 500;

fn new_code(address: impl Into<Expr>) -> v2_db_use::Step {
    add(CODES)
        .set(ID.set(WHICH))
        .set(USER_ID.set(WHO))
        .set(PURPOSE.set(WHY))
        .set(EPOCH.set(AT))
        .set(EXPIRES.set(ENDS))
        .set(USED.set(false))
        .set(ADDRESS.set(address))
}

/// Codes of this user and purpose that still work. Expired rows do not count;
/// the background work removes them.
fn live() -> v2_db_use::Step {
    count(CODES)
        .when(USER_ID.eq(WHO))
        .when(PURPOSE.eq(WHY))
        .when(USED.eq(false))
        .when(EXPIRES.gt(NOW))
        .named("live")
}

fn room() -> v2_db_use::Step {
    check(counted("live"), Sign::Less, MOST, "E_CONFLICT", "too many codes")
}

pub(super) fn functions() -> Vec<Function> {
    vec![
        Function::new(ADD_CODE, &[WHICH, WHO, WHY, AT, ENDS, MOST, NOW])
            .then(get(USERS, WHO).lock())
            .then(live())
            .then(room())
            .then(new_code("")),
        // One row for each address, written first: two requests of one address go
        // one after the other.
        Function::new(HOLD_ADDRESS, &[KEY, NOW]).then(
            put(ATTEMPTS, &[ID])
                .set(ID.set(KEY))
                .set(FAILURES.set(0))
                .set(LOCKED_UNTIL.set(0))
                .set(UPDATED.set(NOW))
                .update(UPDATED.set(NOW)),
        ),
        // The oldest first. Only a challenge of a login has an address.
        Function::new(LOGIN_CODES_OF, &[FROM, NOW])
            .then(
                find(CODES)
                    .when(ADDRESS.eq(FROM))
                    .when(USED.eq(false))
                    .when(EXPIRES.gt(NOW))
                    .by(EXPIRES.asc())
                    .limit(LOOK),
            )
            .gives(&[ID]),
        Function::new(DROP_CODES, &[WHICH_ALL]).then(remove(CODES).when(ID.among(WHICH_ALL))).gives_count(),
        Function::new(ADD_LOGIN_CODE, &[WHICH, WHO, WHY, AT, ENDS, FROM, MOST, NOW])
            .then(live())
            .then(room())
            .then(new_code(FROM)),
        Function::new(TAKE_CODE, &[WHICH, NOW])
            .then(take(CODES, 1).when(ID.eq(WHICH)).when(USED.eq(false)).when(EXPIRES.gt(NOW)).set(USED.set(true)))
            .gives(&[USER_ID, PURPOSE, EPOCH, EXPIRES]),
        // The row is still there, so it cannot be added again.
        Function::new(GIVE_BACK_CODE, &[WHICH])
            .then(change(CODES).when(ID.eq(WHICH)).when(USED.eq(true)).set(USED.set(false))),
    ]
}
