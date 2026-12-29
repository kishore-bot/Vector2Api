//! The tables of this module that name a user, for the module `userdata`. No
//! password, hash, digest, sealed secret or key material is ever shown. The
//! tables without a tenant are read only for an account that the service has
//! already found in the tenant of the request.

use v2_db_use::{Arg, Col, Fun, Function, page};
use v2_userdata_contract::{Shown, Source, same};

use super::tables::*;

const USER_OF: Fun = Fun("user_of_person");
const SESSIONS_OF: Fun = Fun("sessions_of_person");
const KEYS_OF: Fun = Fun("keys_of_person");
const TOTP_OF: Fun = Fun("totp_of_person");
const RECOVERY_OF: Fun = Fun("recovery_of_person");
const PASSKEYS_OF: Fun = Fun("passkeys_of_person");
const CODES_OF: Fun = Fun("codes_of_person");
const ENDED_OF: Fun = Fun("ended_of_person");

const A_USER: Arg = Arg::text("user");
const A_TENANT: Arg = Arg::text("tenant");
const A_CURSOR: Arg = Arg::text("cursor").optional();
const PART: i64 = 200;

/// A table that the account takes with it when it is deleted.
const fn of(table: &'static str, page: Fun, user: Col, shown: &'static [Shown]) -> Source {
    Source {
        table,
        kept: "",
        page,
        // Deleting the account removes them: see `services::person`.
        drop: None,
        other: None,
        scoped: false,
        key: ID,
        tenant: None,
        user,
        named: same,
        shown,
    }
}

pub(crate) const SOURCES: &[Source] = &[
    Source {
        tenant: Some(TENANT),
        ..of(
            "login account",
            USER_OF,
            ID,
            &[Shown::Text(USERNAME), Shown::Text(PERMISSIONS), Shown::Bool(ENABLED), Shown::Bool(CONFIRMED)],
        )
    },
    of("login sessions", SESSIONS_OF, USER_ID, &[Shown::Int(EXPIRES), Shown::Int(ENDS_AT)]),
    Source {
        tenant: Some(TENANT),
        ..of("API keys", KEYS_OF, USER_ID, &[Shown::Text(NAME), Shown::Text(CAP), Shown::Int(EXPIRES)])
    },
    of("two-step login", TOTP_OF, USER_ID, &[Shown::Bool(ENABLED)]),
    of("recovery codes", RECOVERY_OF, USER_ID, &[]),
    of("passkeys", PASSKEYS_OF, USER_ID, &[Shown::Text(NAME), Shown::Int(ADDED), Shown::Int(LAST_USED)]),
    of("login codes", CODES_OF, USER_ID, &[Shown::Text(PURPOSE), Shown::Int(EXPIRES), Shown::Text(ADDRESS)]),
    Source {
        kept: "blocks tokens of the deleted account; it holds the user id and a time only",
        ..of("ended accounts", ENDED_OF, ID, &[Shown::Int(UNTIL)])
    },
];

pub(super) fn functions() -> [Function; 8] {
    let by = |fun, table, user: Col, columns: &[Col]| {
        Function::new(fun, &[A_USER, A_CURSOR])
            .then(page(table, PART, A_CURSOR).when(user.eq(A_USER)).by(ID.asc()))
            .gives(columns)
    };
    let in_tenant = |fun, table, user: Col, columns: &[Col]| {
        Function::new(fun, &[A_TENANT, A_USER, A_CURSOR])
            .then(page(table, PART, A_CURSOR).when(TENANT.eq(A_TENANT)).when(user.eq(A_USER)).by(ID.asc()))
            .gives(columns)
    };
    [
        in_tenant(USER_OF, USERS, ID, &[ID, TENANT, USERNAME, PERMISSIONS, ENABLED, CONFIRMED]),
        by(SESSIONS_OF, SESSIONS, USER_ID, &[ID, USER_ID, EXPIRES, ENDS_AT]),
        in_tenant(KEYS_OF, KEYS, USER_ID, &[ID, TENANT, USER_ID, NAME, CAP, EXPIRES]),
        by(TOTP_OF, TOTP, USER_ID, &[ID, USER_ID, ENABLED]),
        by(RECOVERY_OF, RECOVERY, USER_ID, &[ID, USER_ID]),
        by(PASSKEYS_OF, PASSKEYS, USER_ID, &[ID, USER_ID, NAME, ADDED, LAST_USED]),
        by(CODES_OF, CODES, USER_ID, &[ID, USER_ID, PURPOSE, EXPIRES, ADDRESS]),
        by(ENDED_OF, ENDED, ID, &[ID, UNTIL]),
    ]
}
