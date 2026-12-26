//! The functions on accounts and sessions.

use v2_db_use::{Arg, Fun, Function, add, change, find, remove, take};

use super::tables::*;

pub(super) const ADD_USER: Fun = Fun("add_user");
pub(super) const USER_BY_NAME: Fun = Fun("user_by_name");
pub(super) const USER_BY_ID: Fun = Fun("user_by_id");
pub(super) const USERS_BY_ID: Fun = Fun("users_by_id");
pub(super) const SET_PASSWORD: Fun = Fun("set_password");
pub(super) const REHASH: Fun = Fun("rehash");
pub(super) const BUMP_EPOCH: Fun = Fun("bump_epoch");
pub(super) const SET_KNOWN: Fun = Fun("set_known");
pub(super) const SET_CONFIRMED: Fun = Fun("set_confirmed");
pub(super) const SET_PERMISSIONS: Fun = Fun("set_permissions");
pub(super) const ENABLE: Fun = Fun("enable");
pub(super) const DISABLE: Fun = Fun("disable");
pub(super) const DELETE_USER: Fun = Fun("delete_user");
pub(super) const DELETE_CODES: Fun = Fun("delete_codes");
pub(super) const ADD_SESSION: Fun = Fun("add_session");
pub(super) const ROTATE: Fun = Fun("rotate");
pub(super) const END_SESSION: Fun = Fun("end_session");
pub(super) const PRUNE_SESSIONS: Fun = Fun("prune_sessions");

const WHO: Arg = Arg::text("who");
const OF: Arg = Arg::text("tenant");
const NAMED: Arg = Arg::text("username");
const HASH: Arg = Arg::text("password");
const OLD: Arg = Arg::text("old");
const AT: Arg = Arg::int("epoch");
const ALLOWED: Arg = Arg::text("permissions");
const ADDRESSES: Arg = Arg::text("known");
const ON: Arg = Arg::bool("on");
const DONE: Arg = Arg::bool("confirmed");
const MANY: Arg = Arg::text("ids").list();
const SESSION: Arg = Arg::text("session");
const UNTIL: Arg = Arg::int("expires");
const NOW: Arg = Arg::int("now");

const ROW: [v2_db_use::Col; 9] =
    [ID, TENANT, USERNAME, PASSWORD, EPOCH, PERMISSIONS, ENABLED, CONFIRMED, KNOWN];

pub(super) fn functions() -> Vec<Function> {
    let one = |fun, args: &[Arg], step| Function::new(fun, args).then(step).gives_count();
    vec![
        Function::new(ADD_USER, &[WHO, OF, NAMED, HASH, ALLOWED, DONE]).then(
            add(USERS)
                .set(ID.set(WHO))
                .set(TENANT.set(OF))
                .set(USERNAME.set(NAMED))
                .set(PASSWORD.set(HASH))
                .set(EPOCH.set(0))
                .set(PERMISSIONS.set(ALLOWED))
                .set(ENABLED.set(true))
                .set(CONFIRMED.set(DONE))
                .set(KNOWN.set("")),
        ),
        Function::new(USER_BY_NAME, &[NAMED]).then(find(USERS).when(USERNAME.eq(NAMED)).limit(1)).gives(&ROW),
        Function::new(USER_BY_ID, &[WHO]).then(find(USERS).when(ID.eq(WHO)).limit(1)).gives(&ROW),
        Function::new(USERS_BY_ID, &[MANY]).then(find(USERS).when(ID.among(MANY)).limit(1000)).gives(&ROW),
        one(
            SET_PASSWORD,
            &[WHO, AT, HASH],
            change(USERS).when(ID.eq(WHO)).when(EPOCH.eq(AT)).set(PASSWORD.set(HASH)).set(EPOCH.set(EPOCH.plus(1))),
        ),
        one(REHASH, &[WHO, OLD, HASH], change(USERS).when(ID.eq(WHO)).when(PASSWORD.eq(OLD)).set(PASSWORD.set(HASH))),
        one(BUMP_EPOCH, &[WHO, AT], change(USERS).when(ID.eq(WHO)).when(EPOCH.eq(AT)).set(EPOCH.set(EPOCH.plus(1)))),
        one(SET_KNOWN, &[WHO, OLD, ADDRESSES], change(USERS).when(ID.eq(WHO)).when(KNOWN.eq(OLD)).set(KNOWN.set(ADDRESSES))),
        one(SET_CONFIRMED, &[WHO], change(USERS).when(ID.eq(WHO)).set(CONFIRMED.set(true))),
        one(
            SET_PERMISSIONS,
            &[WHO, OF, ALLOWED],
            change(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).set(PERMISSIONS.set(ALLOWED)),
        ),
        one(ENABLE, &[WHO, OF, ON], change(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).set(ENABLED.set(ON))),
        one(
            DISABLE,
            &[WHO, OF],
            change(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).set(ENABLED.set(false)).set(EPOCH.set(EPOCH.plus(1))),
        ),
        // Sessions, keys, two-step data, recovery codes and passkeys go with it.
        one(DELETE_USER, &[WHO, OF], remove(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF))),
        one(DELETE_CODES, &[WHO], remove(CODES).when(USER_ID.eq(WHO))),
        Function::new(ADD_SESSION, &[SESSION, WHO, HASH, AT, UNTIL]).then(
            add(SESSIONS)
                .set(ID.set(SESSION))
                .set(USER_ID.set(WHO))
                .set(DIGEST.set(HASH))
                .set(EPOCH.set(AT))
                .set(EXPIRES.set(UNTIL)),
        ),
        Function::new(ROTATE, &[SESSION, OLD, HASH, NOW])
            .then(
                take(SESSIONS, 1)
                    .when(ID.eq(SESSION))
                    .when(DIGEST.eq(OLD))
                    .when(EXPIRES.gt(NOW))
                    .set(DIGEST.set(HASH)),
            )
            .gives(&[USER_ID, EPOCH]),
        one(END_SESSION, &[SESSION], remove(SESSIONS).when(ID.eq(SESSION))),
        one(PRUNE_SESSIONS, &[WHO, NOW], remove(SESSIONS).when(USER_ID.eq(WHO)).when(EXPIRES.le(NOW))),
    ]
}

