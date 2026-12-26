//! The functions on the lock after wrong passwords, and on API keys.

use v2_db_use::{Arg, Fun, Function, Sign, add, change, check, count, counted, find, get, put, remove};

use super::guard::{AT, WHO, guarded};
use super::tables::*;

pub(super) const OPEN_ATTEMPT: Fun = Fun("open_attempt");
pub(super) const COUNT_ATTEMPT: Fun = Fun("count_attempt");
pub(super) const FAILURES_OF: Fun = Fun("failures_of");
pub(super) const LOCK: Fun = Fun("lock");
pub(super) const REFUND: Fun = Fun("refund");
pub(super) const FORGET: Fun = Fun("forget");
pub(super) const CLEAN_ATTEMPTS: Fun = Fun("clean_attempts");
pub(super) const ADD_KEY: Fun = Fun("add_key");
pub(super) const KEYS_OF: Fun = Fun("keys_of");
pub(super) const KEYS_AFTER: Fun = Fun("keys_after");
pub(super) const REMOVE_KEY: Fun = Fun("remove_key");
pub(super) const REMOVE_KEYS: Fun = Fun("remove_keys");

const KEY: Arg = Arg::text("key");
const NOW: Arg = Arg::int("now");
const BEFORE: Arg = Arg::int("before");
const UNTIL_THEN: Arg = Arg::int("until");
const MOST: Arg = Arg::int("most");
const WHICH: Arg = Arg::text("id");
const HASH: Arg = Arg::text("digest");
const OF: Arg = Arg::text("tenant");
const CALLED: Arg = Arg::text("name");
const CAPPED: Arg = Arg::text("cap");
const ENDS: Arg = Arg::int("expires");

const KEY_ROW: [v2_db_use::Col; 7] = [ID, USER_ID, DIGEST, TENANT, NAME, CAP, EXPIRES];

fn one(fun: Fun, args: &[Arg], step: v2_db_use::Step) -> Function {
    Function::new(fun, args).then(step).gives_count()
}

pub(super) fn functions() -> Vec<Function> {
    let mut all = lock();
    all.extend(keys());
    all
}

fn lock() -> Vec<Function> {
    vec![
        Function::new(OPEN_ATTEMPT, &[KEY, NOW, BEFORE])
            .then(
                put(ATTEMPTS, &[ID])
                    .set(ID.set(KEY))
                    .set(FAILURES.set(0))
                    .set(LOCKED_UNTIL.set(0))
                    .set(UPDATED.set(NOW)),
            )
            .then(
                change(ATTEMPTS)
                    .when(ID.eq(KEY))
                    .when(UPDATED.lt(BEFORE))
                    .set(FAILURES.set(0))
                    .set(LOCKED_UNTIL.set(0))
                    .set(UPDATED.set(NOW)),
            ),
        one(
            COUNT_ATTEMPT,
            &[KEY, NOW],
            change(ATTEMPTS)
                .when(ID.eq(KEY))
                .when(LOCKED_UNTIL.le(NOW))
                .set(FAILURES.set(FAILURES.plus(1))),
        ),
        Function::new(FAILURES_OF, &[KEY]).then(get(ATTEMPTS, KEY).lock()).gives(&[FAILURES]),
        one(LOCK, &[KEY, UNTIL_THEN], change(ATTEMPTS).when(ID.eq(KEY)).set(LOCKED_UNTIL.set(UNTIL_THEN))),
        // Only an admitted attempt is refunded, so the lock there is its own.
        one(
            REFUND,
            &[KEY],
            change(ATTEMPTS)
                .when(ID.eq(KEY))
                .when(FAILURES.gt(0))
                .set(FAILURES.set(FAILURES.minus(1)))
                .set(LOCKED_UNTIL.set(0)),
        ),
        one(FORGET, &[KEY], remove(ATTEMPTS).when(ID.eq(KEY))),
        one(CLEAN_ATTEMPTS, &[BEFORE], remove(ATTEMPTS).when(UPDATED.lt(BEFORE))),
    ]
}

fn keys() -> Vec<Function> {
    vec![
        // The lock on the user row keeps two calls from both adding the last one.
        guarded(ADD_KEY, &[WHICH, WHO, HASH, OF, CALLED, CAPPED, ENDS, MOST, AT])
            .then(count(KEYS).when(USER_ID.eq(WHO)).named("held"))
            .then(check(counted("held"), Sign::Less, MOST, "E_LIMIT", "too many keys"))
            .then(
                add(KEYS)
                    .set(ID.set(WHICH))
                    .set(USER_ID.set(WHO))
                    .set(DIGEST.set(HASH))
                    .set(TENANT.set(OF))
                    .set(NAME.set(CALLED))
                    .set(CAP.set(CAPPED))
                    .set(EXPIRES.set(ENDS)),
            ),
        Function::new(KEYS_OF, &[WHO])
            .then(find(KEYS).when(USER_ID.eq(WHO)).by(ID.asc()).limit(100))
            .gives(&KEY_ROW),
        Function::new(KEYS_AFTER, &[WHICH, MOST])
            .then(find(KEYS).when(ID.gt(WHICH)).by(ID.asc()).limit(MOST))
            .gives(&KEY_ROW),
        one(REMOVE_KEY, &[WHO, WHICH], remove(KEYS).when(ID.eq(WHICH)).when(USER_ID.eq(WHO))),
        one(REMOVE_KEYS, &[WHO], remove(KEYS).when(USER_ID.eq(WHO))),
    ]
}
