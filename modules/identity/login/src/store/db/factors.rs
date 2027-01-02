//! The functions on two-step login and passkeys.

use v2_db_use::{Arg, Fun, Function, Sign, add, change, check, count, counted, find, put, remove};

use super::guard::{AT, WHO, guarded};
use super::tables::*;

pub(super) const TOTP_OF: Fun = Fun("totp_of");
pub(super) const START_TOTP: Fun = Fun("start_totp");
pub(super) const ENABLE_TOTP: Fun = Fun("enable_totp");
pub(super) const DROP_RECOVERY: Fun = Fun("drop_recovery");
pub(super) const ADD_RECOVERY: Fun = Fun("add_recovery");
pub(super) const USE_STEP: Fun = Fun("use_step");
pub(super) const RESEAL_TOTP: Fun = Fun("reseal_totp");
pub(super) const USE_RECOVERY: Fun = Fun("use_recovery");
pub(super) const REMOVE_TOTP: Fun = Fun("remove_totp");
pub(super) const ADD_PASSKEY: Fun = Fun("add_passkey");
pub(super) const PASSKEY: Fun = Fun("passkey");
pub(super) const PASSKEYS_OF: Fun = Fun("passkeys_of");
pub(super) const USE_PASSKEY: Fun = Fun("use_passkey");
pub(super) const REMOVE_PASSKEY: Fun = Fun("remove_passkey");

const MOST: Arg = Arg::int("most");
const WHICH: Arg = Arg::text("id");
const CALLED: Arg = Arg::text("name");
const BOX: Arg = Arg::text("sealed");
const NEW_BOX: Arg = Arg::text("sealed_new");
const STEP: Arg = Arg::int("step");
const KIND: Arg = Arg::int("algorithm");
const PUBLIC: Arg = Arg::text("public_key");
const SEEN: Arg = Arg::int("counter");
const NEXT: Arg = Arg::int("next");
const NOW: Arg = Arg::int("now");

const PASSKEY_ROW: [v2_db_use::Col; 8] =
    [ID, USER_ID, NAME, ALGORITHM, PUBLIC_KEY, COUNTER, ADDED, LAST_USED];

fn one(fun: Fun, args: &[Arg], step: v2_db_use::Step) -> Function {
    Function::new(fun, args).then(step).gives_count()
}

pub(super) fn functions() -> Vec<Function> {
    let mut all = totp();
    all.extend(passkeys());
    all
}

fn totp() -> Vec<Function> {
    vec![
        Function::new(TOTP_OF, &[WHO])
            .then(find(TOTP).when(ID.eq(WHO)).limit(1))
            .gives(&[SEALED, ENABLED, LAST_STEP, EPOCH]),
        guarded(START_TOTP, &[WHO, BOX, AT])
            .then(
                put(TOTP, &[ID])
                    .set(ID.set(WHO))
                    .set(USER_ID.set(WHO))
                    .set(SEALED.set(BOX))
                    .set(ENABLED.set(false))
                    .set(LAST_STEP.set(0))
                    .set(EPOCH.set(AT)),
            )
            .then(change(TOTP).when(ID.eq(WHO)).when(ENABLED.eq(false)).set(SEALED.set(BOX)).set(EPOCH.set(AT)))
            .gives_count(),
        // Only a secret of this epoch: one that was made before a reset never
        // turns on, whoever confirms it.
        guarded(ENABLE_TOTP, &[WHO, BOX, STEP, AT])
            .then(
                change(TOTP)
                    .when(ID.eq(WHO))
                    .when(ENABLED.eq(false))
                    .when(SEALED.eq(BOX))
                    .when(EPOCH.eq(AT))
                    .set(ENABLED.set(true))
                    .set(LAST_STEP.set(STEP)),
            )
            .gives_count(),
        one(DROP_RECOVERY, &[WHO], remove(RECOVERY).when(USER_ID.eq(WHO))),
        Function::new(ADD_RECOVERY, &[WHICH, WHO]).then(add(RECOVERY).set(ID.set(WHICH)).set(USER_ID.set(WHO))),
        one(
            USE_STEP,
            &[WHO, STEP],
            change(TOTP).when(ID.eq(WHO)).when(ENABLED.eq(true)).when(LAST_STEP.lt(STEP)).set(LAST_STEP.set(STEP)),
        ),
        one(RESEAL_TOTP, &[WHO, BOX, NEW_BOX], change(TOTP).when(ID.eq(WHO)).when(SEALED.eq(BOX)).set(SEALED.set(NEW_BOX))),
        one(USE_RECOVERY, &[WHO, WHICH], remove(RECOVERY).when(ID.eq(WHICH)).when(USER_ID.eq(WHO))),
        guarded(REMOVE_TOTP, &[WHO, AT])
            .then(remove(RECOVERY).when(USER_ID.eq(WHO)))
            .then(remove(TOTP).when(ID.eq(WHO)))
            .gives_count(),
    ]
}

fn passkeys() -> Vec<Function> {
    vec![
        guarded(ADD_PASSKEY, &[WHICH, WHO, CALLED, KIND, PUBLIC, SEEN, MOST, AT, NOW])
            .then(count(PASSKEYS).when(USER_ID.eq(WHO)).named("held"))
            .then(check(counted("held"), Sign::Less, MOST, "E_LIMIT", "too many passkeys"))
            .then(
                add(PASSKEYS)
                    .set(ID.set(WHICH))
                    .set(USER_ID.set(WHO))
                    .set(NAME.set(CALLED))
                    .set(ALGORITHM.set(KIND))
                    .set(PUBLIC_KEY.set(PUBLIC))
                    .set(COUNTER.set(SEEN))
                    .set(ADDED.set(NOW))
                    .set(LAST_USED.set(0)),
            ),
        Function::new(PASSKEY, &[WHICH]).then(find(PASSKEYS).when(ID.eq(WHICH)).limit(1)).gives(&PASSKEY_ROW),
        Function::new(PASSKEYS_OF, &[WHO])
            .then(find(PASSKEYS).when(USER_ID.eq(WHO)).by(ID.asc()).limit(100))
            .gives(&PASSKEY_ROW),
        one(
            USE_PASSKEY,
            &[WHICH, SEEN, NEXT, NOW],
            change(PASSKEYS).when(ID.eq(WHICH)).when(COUNTER.eq(SEEN)).set(COUNTER.set(NEXT)).set(LAST_USED.set(NOW)),
        ),
        one(REMOVE_PASSKEY, &[WHO, WHICH], remove(PASSKEYS).when(ID.eq(WHICH)).when(USER_ID.eq(WHO))),
    ]
}
