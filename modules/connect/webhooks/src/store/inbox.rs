//! The functions on stored senders and received calls. `sender` of a received
//! call is its path or its stored sender, `message` a hash of its id or body.

use v2_db_use::{Arg, Fun, Function, add, change, find, none, put, remove};

use crate::store::tables::*;

pub(crate) const SENDER_ADD: Fun = Fun("sender_add");
pub(crate) const SENDER_BY_ID: Fun = Fun("sender_by_id");
pub(crate) const SENDER_ALL: Fun = Fun("sender_all");
pub(crate) const SENDER_ROTATE: Fun = Fun("sender_rotate");
pub(crate) const SENDER_RENEW: Fun = Fun("sender_renew");
pub(crate) const SENDER_REMOVE: Fun = Fun("sender_remove");
pub(crate) const TAKE: Fun = Fun("received_take");
pub(crate) const RECEIVED_ONE: Fun = Fun("received_one");
pub(crate) const CLEAN: Fun = Fun("received_clean");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_ID: Arg = Arg::of("id", ID);
const A_NAME: Arg = Arg::of("name", NAME);
const A_SECRET: Arg = Arg::of("secret", SECRET);
const A_WAS: Arg = Arg::of("was", SECRET);
const A_OLDER: Arg = Arg::of("older", OLD_SECRET).optional();
const A_OLD: Arg = Arg::of("old_secret", OLD_SECRET);
const A_UNTIL: Arg = Arg::of("old_until", OLD_UNTIL);
const A_SENDER: Arg = Arg::of("sender", SENDER);
const A_MESSAGE: Arg = Arg::of("message", MESSAGE);
const A_BODY: Arg = Arg::of("body", BODY);
const A_TIME: Arg = Arg::of("time", MADE);

const ROW: [v2_db_use::Col; 6] = [ID, TENANT, NAME, SECRET, OLD_SECRET, OLD_UNTIL];

pub(crate) fn functions() -> Vec<Function> {
    vec![
        Function::new(SENDER_ADD, &[A_TENANT, A_ID, A_NAME, A_SECRET])
            .then(
                add(SENDERS)
                    .set(TENANT.set(A_TENANT))
                    .set(ID.set(A_ID))
                    .set(NAME.set(A_NAME))
                    .set(SECRET.set(A_SECRET))
                    .set(OLD_SECRET.set(none()))
                    .set(OLD_UNTIL.set(none())),
            )
            .gives(&[ID]),
        Function::new(SENDER_BY_ID, &[A_ID]).then(find(SENDERS).when(ID.eq(A_ID)).limit(1)).gives(&ROW),
        Function::new(SENDER_ALL, &[A_TENANT])
            .then(find(SENDERS).when(TENANT.eq(A_TENANT)).by(MADE.asc()).limit(100))
            .gives(&ROW),
        Function::new(SENDER_ROTATE, &[A_TENANT, A_ID, A_SECRET, A_OLD, A_UNTIL])
            .then(
                change(SENDERS)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .when(SECRET.eq(A_OLD))
                    .set(OLD_SECRET.set(A_OLD))
                    .set(OLD_UNTIL.set(A_UNTIL))
                    .set(SECRET.set(A_SECRET)),
            )
            .gives_count(),
        Function::new(SENDER_RENEW, &[A_TENANT, A_ID, A_WAS, A_SECRET, A_OLDER])
            .then(
                change(SENDERS)
                    .when(TENANT.eq(A_TENANT))
                    .when(ID.eq(A_ID))
                    .when(SECRET.eq(A_WAS))
                    .set(SECRET.set(A_SECRET))
                    .set(OLD_SECRET.set(A_OLDER)),
            )
            .gives_count(),
        Function::new(SENDER_REMOVE, &[A_TENANT, A_ID])
            .then(remove(SENDERS).when(TENANT.eq(A_TENANT)).when(ID.eq(A_ID)))
            .gives_count(),
        // Without an update a message that is there stays, and is not new.
        Function::new(TAKE, &[A_TENANT, A_ID, A_SENDER, A_MESSAGE, A_BODY])
            .then(
                put(RECEIVED, &[SENDER, MESSAGE])
                    .set(TENANT.set(A_TENANT))
                    .set(ID.set(A_ID))
                    .set(SENDER.set(A_SENDER))
                    .set(MESSAGE.set(A_MESSAGE))
                    .set(BODY.set(A_BODY)),
            )
            .gives(&[ID]),
        Function::new(RECEIVED_ONE, &[A_TENANT, A_ID])
            .then(find(RECEIVED).when(TENANT.eq(A_TENANT)).when(ID.eq(A_ID)).limit(1))
            .gives(&[BODY]),
        Function::new(CLEAN, &[A_TIME]).then(remove(RECEIVED).when(MADE.lt(A_TIME))).gives_count(),
    ]
}
