//! The tables of this module that name a user, for the module `userdata`: the
//! memberships, and the log of role changes, which stays.

use v2_db_use::{Arg, Col, Fun, Function, page};
use v2_userdata_contract::{Shown, Source, same};

use super::functions::{ACTION, ACTOR, AT, DETAIL, ID, LOG, MEMBERS, ROLE, TENANT, UID, USER};

const MEMBER_ROWS: Fun = Fun("memberships_of_person");
const LOG_BY: Fun = Fun("log_by_person");
const LOG_ABOUT: Fun = Fun("log_about_person");

const A_TENANT: Arg = Arg::text("tenant");
const A_USER: Arg = Arg::text("user");
const A_CURSOR: Arg = Arg::text("cursor").optional();
const PART: i64 = 200;

const LOG_KEPT: &str = "the log of role changes is the audit record";

const fn log(table: &'static str, page: Fun, user: Col, shown: &'static [Shown]) -> Source {
    Source {
        table,
        kept: LOG_KEPT,
        page,
        drop: None,
        other: None,
        scoped: false,
        key: UID,
        tenant: Some(TENANT),
        user,
        named: same,
        shown,
    }
}

pub(crate) const SOURCES: &[Source] = &[
    Source {
        table: "role memberships",
        kept: "",
        page: MEMBER_ROWS,
        // Removed as `roles.forget/1` does it, so every worker reads again.
        drop: None,
        other: None,
        scoped: false,
        key: ID,
        tenant: Some(TENANT),
        user: USER,
        named: same,
        shown: &[Shown::Text(ROLE)],
    },
    log("role log: changes by this user", LOG_BY, ACTOR, &[Shown::Text(ACTION), Shown::Text(ROLE), Shown::Time(AT)]),
    log("role log: changes about this user", LOG_ABOUT, DETAIL, &[Shown::Text(ACTION), Shown::Text(ROLE), Shown::Time(AT)]),
];

pub(super) fn functions() -> [Function; 3] {
    let of = |fun, table, user: Col, key: Col, columns: &[Col]| {
        Function::new(fun, &[A_TENANT, A_USER, A_CURSOR])
            .then(page(table, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(user.eq(A_USER)).by(key.asc()))
            .gives(columns)
    };
    [
        of(MEMBER_ROWS, MEMBERS, USER, ID, &[ID, TENANT, USER, ROLE]),
        of(LOG_BY, LOG, ACTOR, UID, &[UID, TENANT, ACTOR, ACTION, ROLE, AT]),
        of(LOG_ABOUT, LOG, DETAIL, UID, &[UID, TENANT, DETAIL, ACTION, ROLE, AT]),
    ]
}
