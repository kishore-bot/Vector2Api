//! The table of the notes and its functions. Every function takes the tenant and
//! the user and puts both into its condition; only the clean-up works for all.

use v2_db_use::{Arg, Col, Fun, Function, Sign, Table, Tenant, add, check, clock, clock_plus, count, counted, find, put, remove};

use crate::book::tables::{CALLS, DAY, ID, MADE, SPEND, TENANT, TOKENS, USER, WHO};

pub(crate) const NOTES: &str = "v2_agent_notes";
pub(crate) const TEXT: Col = Col::text("text");
pub(crate) const EXPIRES: Col = Col::time("expires");

pub(crate) const ADD_NOTE: Fun = Fun("add_note");
pub(crate) const LIST_NOTES: Fun = Fun("list_notes");
pub(crate) const FORGET_NOTE: Fun = Fun("forget_note");
pub(crate) const FORGET_NOTES: Fun = Fun("forget_notes");
// The only functions of this table without a tenant: the clean-up.
pub(crate) const OLD_NOTES: Fun = Fun("old_notes");
pub(crate) const DROP_OLD_NOTES: Fun = Fun("drop_old_notes");

const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_USER: Arg = Arg::of("user", USER);
const A_WHO: Arg = Arg::of("who", WHO);
const A_DAY: Arg = Arg::of("day", DAY);
const A_ID: Arg = Arg::of("id", ID);
const A_TEXT: Arg = Arg::of("text", TEXT);
const IDS: Arg = Arg::of("ids", ID).list();
const SECONDS: Arg = Arg::int("seconds");
const MOST: Arg = Arg::int("most");

pub(crate) const COLUMNS: [Col; 4] = [ID, TEXT, MADE, EXPIRES];

pub(crate) fn table() -> Table {
    Table::new(NOTES, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(USER)
        .column(TEXT)
        .made_now(MADE)
        .column(EXPIRES)
        .index(&[TENANT, USER, MADE])
        .index(&[EXPIRES])
}

pub(crate) fn functions() -> [Function; 6] {
    [
        // The row of the user in the spend table is locked first, so two calls of
        // one user count one after the other and never pass the limit together.
        Function::new(ADD_NOTE, &[A_TENANT, A_USER, A_WHO, A_DAY, A_TEXT, SECONDS, MOST])
            .then(
                put(SPEND, &[TENANT, WHO, DAY])
                    .set(TENANT.set(A_TENANT))
                    .set(WHO.set(A_WHO))
                    .set(DAY.set(A_DAY))
                    .set(TOKENS.set(0_i64))
                    .set(CALLS.set(0_i64))
                    .update(CALLS.set(CALLS.plus(0_i64))),
            )
            .then(remove(NOTES).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)).when(EXPIRES.le(clock())))
            .then(count(NOTES).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)).named("have"))
            .then(check(counted("have"), Sign::Less, MOST, "E_CONFLICT", "the memory of this user is full"))
            .then(
                add(NOTES)
                    .set(TENANT.set(A_TENANT))
                    .set(USER.set(A_USER))
                    .set(TEXT.set(A_TEXT))
                    .set(EXPIRES.set(clock_plus(SECONDS))),
            )
            .gives(&COLUMNS),
        Function::new(LIST_NOTES, &[A_TENANT, A_USER, MOST])
            .then(
                find(NOTES)
                    .when(TENANT.eq(A_TENANT))
                    .when(USER.eq(A_USER))
                    .when(EXPIRES.gt(clock()))
                    .by(MADE.desc())
                    .limit(MOST),
            )
            .gives(&COLUMNS),
        Function::new(FORGET_NOTE, &[A_TENANT, A_USER, A_ID])
            .then(remove(NOTES).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)).when(ID.eq(A_ID)))
            .gives_count(),
        Function::new(FORGET_NOTES, &[A_TENANT, A_USER])
            .then(remove(NOTES).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)))
            .gives_count(),
        Function::new(OLD_NOTES, &[MOST])
            .then(find(NOTES).when(EXPIRES.le(clock())).by(EXPIRES.asc()).limit(MOST))
            .gives(&[ID]),
        Function::new(DROP_OLD_NOTES, &[IDS])
            .then(remove(NOTES).when(ID.among(IDS)).when(EXPIRES.le(clock())))
            .gives_count(),
    ]
}
