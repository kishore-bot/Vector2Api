//! The functions on the lock, API keys, two-step login, codes and passkeys.

use v2_db_use::{Arg, Fun, Function, Sign, add, change, check, count, counted, find, get, put, remove, take};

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
pub(super) const TOTP_OF: Fun = Fun("totp_of");
pub(super) const START_TOTP: Fun = Fun("start_totp");
pub(super) const ENABLE_TOTP: Fun = Fun("enable_totp");
pub(super) const DROP_RECOVERY: Fun = Fun("drop_recovery");
pub(super) const ADD_RECOVERY: Fun = Fun("add_recovery");
pub(super) const USE_STEP: Fun = Fun("use_step");
pub(super) const USE_RECOVERY: Fun = Fun("use_recovery");
pub(super) const REMOVE_TOTP: Fun = Fun("remove_totp");
pub(super) const ADD_CODE: Fun = Fun("add_code");
pub(super) const ADD_LOGIN_CODE: Fun = Fun("add_login_code");
pub(super) const TAKE_CODE: Fun = Fun("take_code");
pub(super) const ADD_PASSKEY: Fun = Fun("add_passkey");
pub(super) const PASSKEY: Fun = Fun("passkey");
pub(super) const PASSKEYS_OF: Fun = Fun("passkeys_of");
pub(super) const RAISE_COUNTER: Fun = Fun("raise_counter");
pub(super) const REMOVE_PASSKEY: Fun = Fun("remove_passkey");

const KEY: Arg = Arg::text("key");
const NOW: Arg = Arg::int("now");
const BEFORE: Arg = Arg::int("before");
const UNTIL: Arg = Arg::int("until");
const MOST: Arg = Arg::int("most");
const WHO: Arg = Arg::text("who");
const WHICH: Arg = Arg::text("id");
const HASH: Arg = Arg::text("digest");
const OF: Arg = Arg::text("tenant");
const CALLED: Arg = Arg::text("name");
const CAPPED: Arg = Arg::text("cap");
const ENDS: Arg = Arg::int("expires");
const BOX: Arg = Arg::text("sealed");
const STEP: Arg = Arg::int("step");
const WHY: Arg = Arg::text("purpose");
const AT: Arg = Arg::int("epoch");
const KIND: Arg = Arg::int("algorithm");
const PUBLIC: Arg = Arg::text("public_key");
const SEEN: Arg = Arg::int("counter");
const NEXT: Arg = Arg::int("next");

const KEY_ROW: [v2_db_use::Col; 7] = [ID, USER_ID, DIGEST, TENANT, NAME, CAP, EXPIRES];
const PASSKEY_ROW: [v2_db_use::Col; 6] = [ID, USER_ID, NAME, ALGORITHM, PUBLIC_KEY, COUNTER];

fn one(fun: Fun, args: &[Arg], step: v2_db_use::Step) -> Function {
    Function::new(fun, args).then(step).gives_count()
}

pub(super) fn functions() -> Vec<Function> {
    let mut all = lock();
    all.extend(keys_and_totp());
    all.extend(codes_and_passkeys());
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
        one(LOCK, &[KEY, UNTIL], change(ATTEMPTS).when(ID.eq(KEY)).set(LOCKED_UNTIL.set(UNTIL))),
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

fn keys_and_totp() -> Vec<Function> {
    vec![
        // The lock on the user row keeps two calls from both adding the last one.
        Function::new(ADD_KEY, &[WHICH, WHO, HASH, OF, CALLED, CAPPED, ENDS, MOST])
            .then(get(USERS, WHO).lock())
            .then(count(KEYS).when(USER_ID.eq(WHO)).named("held"))
            .then(check(counted("held"), Sign::Less, MOST, "E_CONFLICT", "too many keys"))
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
        Function::new(TOTP_OF, &[WHO])
            .then(find(TOTP).when(ID.eq(WHO)).limit(1))
            .gives(&[SEALED, ENABLED, LAST_STEP]),
        Function::new(START_TOTP, &[WHO, BOX])
            .then(
                put(TOTP, &[ID])
                    .set(ID.set(WHO))
                    .set(USER_ID.set(WHO))
                    .set(SEALED.set(BOX))
                    .set(ENABLED.set(false))
                    .set(LAST_STEP.set(0)),
            )
            .then(change(TOTP).when(ID.eq(WHO)).when(ENABLED.eq(false)).set(SEALED.set(BOX)))
            .gives_count(),
        one(
            ENABLE_TOTP,
            &[WHO, BOX, STEP],
            change(TOTP)
                .when(ID.eq(WHO))
                .when(ENABLED.eq(false))
                .when(SEALED.eq(BOX))
                .set(ENABLED.set(true))
                .set(LAST_STEP.set(STEP)),
        ),
        one(DROP_RECOVERY, &[WHO], remove(RECOVERY).when(USER_ID.eq(WHO))),
        Function::new(ADD_RECOVERY, &[WHICH, WHO]).then(add(RECOVERY).set(ID.set(WHICH)).set(USER_ID.set(WHO))),
        one(
            USE_STEP,
            &[WHO, STEP],
            change(TOTP).when(ID.eq(WHO)).when(ENABLED.eq(true)).when(LAST_STEP.lt(STEP)).set(LAST_STEP.set(STEP)),
        ),
        one(USE_RECOVERY, &[WHO, WHICH], remove(RECOVERY).when(ID.eq(WHICH)).when(USER_ID.eq(WHO))),
        Function::new(REMOVE_TOTP, &[WHO])
            .then(remove(RECOVERY).when(USER_ID.eq(WHO)))
            .then(remove(TOTP).when(ID.eq(WHO)))
            .gives_count(),
    ]
}

fn new_code() -> v2_db_use::Step {
    add(CODES)
        .set(ID.set(WHICH))
        .set(USER_ID.set(WHO))
        .set(PURPOSE.set(WHY))
        .set(EPOCH.set(AT))
        .set(EXPIRES.set(ENDS))
        .set(USED.set(false))
}

fn codes_and_passkeys() -> Vec<Function> {
    let live = || count(CODES).when(USER_ID.eq(WHO)).when(PURPOSE.eq(WHY)).when(USED.eq(false)).named("live");
    let room = || check(counted("live"), Sign::Less, MOST, "E_CONFLICT", "too many codes");
    vec![
        Function::new(ADD_CODE, &[WHICH, WHO, WHY, AT, ENDS, MOST, NOW])
            .then(get(USERS, WHO).lock())
            .then(remove(CODES).when(USER_ID.eq(WHO)).when(EXPIRES.le(NOW)))
            .then(live())
            .then(room())
            .then(new_code()),
        Function::new(ADD_LOGIN_CODE, &[WHICH, WHO, WHY, AT, ENDS, MOST, NOW])
            .then(remove(CODES).when(EXPIRES.le(NOW)))
            .then(live())
            .then(room())
            .then(new_code()),
        Function::new(TAKE_CODE, &[WHICH, NOW])
            .then(take(CODES, 1).when(ID.eq(WHICH)).when(USED.eq(false)).when(EXPIRES.gt(NOW)).set(USED.set(true)))
            .gives(&[USER_ID, PURPOSE, EPOCH, EXPIRES]),
        Function::new(ADD_PASSKEY, &[WHICH, WHO, CALLED, KIND, PUBLIC, SEEN, MOST])
            .then(get(USERS, WHO).lock())
            .then(count(PASSKEYS).when(USER_ID.eq(WHO)).named("held"))
            .then(check(counted("held"), Sign::Less, MOST, "E_LIMIT", "too many passkeys"))
            .then(
                add(PASSKEYS)
                    .set(ID.set(WHICH))
                    .set(USER_ID.set(WHO))
                    .set(NAME.set(CALLED))
                    .set(ALGORITHM.set(KIND))
                    .set(PUBLIC_KEY.set(PUBLIC))
                    .set(COUNTER.set(SEEN)),
            ),
        Function::new(PASSKEY, &[WHICH]).then(find(PASSKEYS).when(ID.eq(WHICH)).limit(1)).gives(&PASSKEY_ROW),
        Function::new(PASSKEYS_OF, &[WHO])
            .then(find(PASSKEYS).when(USER_ID.eq(WHO)).by(ID.asc()).limit(100))
            .gives(&PASSKEY_ROW),
        one(
            RAISE_COUNTER,
            &[WHICH, SEEN, NEXT],
            change(PASSKEYS).when(ID.eq(WHICH)).when(COUNTER.eq(SEEN)).set(COUNTER.set(NEXT)),
        ),
        one(REMOVE_PASSKEY, &[WHO, WHICH], remove(PASSKEYS).when(ID.eq(WHICH)).when(USER_ID.eq(WHO))),
    ]
}
