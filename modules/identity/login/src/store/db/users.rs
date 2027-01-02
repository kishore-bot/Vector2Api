//! The functions on accounts, and on the ended row that every new epoch writes.

use v2_db_use::{Arg, Expr, Fun, Function, Sign, Step, add, change, check, counted, find, get, put, remove, row};

use super::tables::*;

pub(super) const ADD_USER: Fun = Fun("add_user");
pub(super) const USER_BY_NAME: Fun = Fun("user_by_name");
pub(super) const USER_BY_ID: Fun = Fun("user_by_id");
pub(super) const USERS_BY_ID: Fun = Fun("users_by_id");
pub(super) const SET_PASSWORD: Fun = Fun("set_password");
pub(super) const RESET_PASSWORD: Fun = Fun("reset_password");
pub(super) const REHASH: Fun = Fun("rehash");
pub(super) const BUMP_EPOCH: Fun = Fun("bump_epoch");
pub(super) const SET_KNOWN: Fun = Fun("set_known");
pub(super) const SET_CONFIRMED: Fun = Fun("set_confirmed");
pub(super) const SET_PERMISSIONS: Fun = Fun("set_permissions");
pub(super) const ENABLE: Fun = Fun("enable");
pub(super) const DISABLE: Fun = Fun("disable");
pub(super) const DELETE_USER: Fun = Fun("delete_user");
pub(super) const STOP_TWO_STEP: Fun = Fun("stop_two_step");
pub(super) const REMOVE_PASSKEYS: Fun = Fun("remove_passkeys");

const WHO: Arg = Arg::text("who");
const OF: Arg = Arg::text("tenant");
const NAMED: Arg = Arg::text("username");
const HASH: Arg = Arg::text("password");
const OLD: Arg = Arg::text("old");
const AT: Arg = Arg::int("epoch");
const ALLOWED: Arg = Arg::text("permissions");
const ADDRESSES: Arg = Arg::text("known");
const DONE: Arg = Arg::bool("confirmed");
const MANY: Arg = Arg::text("ids").list();
const KEPT: Arg = Arg::int("until");

const ROW: [v2_db_use::Col; 9] =
    [ID, TENANT, USERNAME, PASSWORD, EPOCH, PERMISSIONS, ENABLED, CONFIRMED, KNOWN];

/// Notes that the sessions of this user ended: `epoch` is the lowest good one.
/// An account only ever gets a higher epoch, so the newest write is right.
fn ended(epoch: impl Into<Expr> + Clone) -> Step {
    put(ENDED, &[ID])
        .set(ID.set(WHO))
        .set(EPOCH.set(epoch.clone()))
        .set(UNTIL.set(KEPT))
        .update(EPOCH.set(epoch))
        .update(UNTIL.set(KEPT))
}

/// The step before was a change that must have found its row.
fn found(step: &'static str) -> Step {
    check(counted(step), Sign::Greater, 0, "E_CONFLICT", "the account changed")
}

fn new_password() -> Step {
    change(USERS)
        .when(ID.eq(WHO))
        .when(EPOCH.eq(AT))
        .set(PASSWORD.set(HASH))
        .set(EPOCH.set(EPOCH.plus(1)))
        .named("changed")
}

/// The epoch that the change above wrote.
fn new_epoch() -> Step {
    get(USERS, WHO).named("after")
}

pub(super) fn functions() -> Vec<Function> {
    let mut all = plain();
    all.extend(ending());
    all
}

/// The functions that end sessions. Each is one transaction.
fn ending() -> Vec<Function> {
    vec![
        Function::new(SET_PASSWORD, &[WHO, AT, HASH, KEPT])
            .then(new_password())
            .then(found("changed"))
            .then(new_epoch())
            .then(ended(row("after", EPOCH))),
        // The password, the epoch and the end of the API keys: all or nothing.
        Function::new(RESET_PASSWORD, &[WHO, AT, HASH, KEPT])
            .then(new_password().when(ENABLED.eq(true)).set(CONFIRMED.set(true)))
            .then(found("changed"))
            .then(new_epoch())
            .then(ended(row("after", EPOCH)))
            .then(remove(KEYS).when(USER_ID.eq(WHO)))
            .gives_count(),
        Function::new(BUMP_EPOCH, &[WHO, AT, KEPT])
            .then(change(USERS).when(ID.eq(WHO)).when(EPOCH.eq(AT)).set(EPOCH.set(EPOCH.plus(1))).named("changed"))
            .then(found("changed"))
            .then(new_epoch())
            .then(ended(row("after", EPOCH))),
        Function::new(DISABLE, &[WHO, OF, KEPT])
            .then(
                change(USERS)
                    .when(ID.eq(WHO))
                    .when(TENANT.eq(OF))
                    .set(ENABLED.set(false))
                    .set(EPOCH.set(EPOCH.plus(1)))
                    .named("changed"),
            )
            .then(found("changed"))
            .then(new_epoch())
            .then(ended(row("after", EPOCH)))
            .gives_value(row("after", EPOCH)),
        // By an admin, so no epoch and no `enabled` is asked. Gives 1 when it was on.
        Function::new(STOP_TWO_STEP, &[WHO, OF, KEPT])
            .then(change(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).set(EPOCH.set(EPOCH.plus(1))).named("changed"))
            .then(found("changed"))
            .then(new_epoch())
            .then(ended(row("after", EPOCH)))
            .then(remove(RECOVERY).when(USER_ID.eq(WHO)))
            .then(remove(TOTP).when(ID.eq(WHO)).when(ENABLED.eq(true)).named("on"))
            // A secret that waits for its first code goes too.
            .then(remove(TOTP).when(ID.eq(WHO)))
            .gives_value(counted("on")),
        Function::new(REMOVE_PASSKEYS, &[WHO, OF, KEPT])
            .then(change(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).set(EPOCH.set(EPOCH.plus(1))).named("changed"))
            .then(found("changed"))
            .then(new_epoch())
            .then(ended(row("after", EPOCH)))
            .then(remove(PASSKEYS).when(USER_ID.eq(WHO)).named("gone"))
            .gives_value(counted("gone")),
        // Sessions, keys, two-step data, recovery codes and passkeys go with it.
        Function::new(DELETE_USER, &[WHO, OF, KEPT])
            .then(remove(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).named("changed"))
            .then(found("changed"))
            .then(ended(i64::MAX))
            .then(remove(CODES).when(USER_ID.eq(WHO))),
    ]
}

fn plain() -> Vec<Function> {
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
        one(REHASH, &[WHO, OLD, HASH], change(USERS).when(ID.eq(WHO)).when(PASSWORD.eq(OLD)).set(PASSWORD.set(HASH))),
        one(SET_KNOWN, &[WHO, OLD, ADDRESSES], change(USERS).when(ID.eq(WHO)).when(KNOWN.eq(OLD)).set(KNOWN.set(ADDRESSES))),
        one(SET_CONFIRMED, &[WHO], change(USERS).when(ID.eq(WHO)).set(CONFIRMED.set(true))),
        one(
            SET_PERMISSIONS,
            &[WHO, OF, ALLOWED],
            change(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).set(PERMISSIONS.set(ALLOWED)),
        ),
        one(ENABLE, &[WHO, OF], change(USERS).when(ID.eq(WHO)).when(TENANT.eq(OF)).set(ENABLED.set(true))),
    ]
}
