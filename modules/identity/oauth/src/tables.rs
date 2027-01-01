//! The tables. Secrets are stored only as SHA-256 in hex. Times are seconds since 1970.
//!
//! | Table | Key | Holds |
//! | --- | --- | --- |
//! | `v2_oauth_codes` | hash of a code | what works once and for a short time: a question to the person (`ask`), a code for a client (`code`), a device that waits (`device`) |
//! | `v2_oauth_grants` | id | what a person allowed a client: the hash of its newest refresh token, its scope and its ends |
//!
//! Each use is ONE statement with a condition on the old state, so of two requests at
//! the same moment, on any worker, one wins.

use v2_db_use::{
    Arg, Col, Fun, Function, Sign, Table, Tenant, add, any, change, check, count, counted, find, page, remove, take,
};
use v2_userdata_contract::{Shown, Source, same};

const CODES: &str = "v2_oauth_codes";
const GRANTS: &str = "v2_oauth_grants";

pub(super) const ID: Col = Col::text("id");
pub(super) const KIND: Col = Col::text("kind");
pub(super) const CLIENT: Col = Col::text("client");
pub(super) const USER: Col = Col::text("user_id");
pub(super) const TENANT: Col = Col::text("tenant");
pub(super) const EPOCH: Col = Col::int("epoch");
pub(super) const SCOPE: Col = Col::text("scope");
pub(super) const REDIRECT: Col = Col::text("redirect");
pub(super) const STATE: Col = Col::text("state").nullable();
pub(super) const CHALLENGE: Col = Col::text("challenge");
pub(super) const NONCE: Col = Col::text("nonce").nullable();
pub(super) const JKT: Col = Col::text("jkt").nullable();
pub(super) const SIGNED_IN: Col = Col::int("signed_in");
/// The grant that a code makes, or the device row that a question is about.
pub(super) const ABOUT: Col = Col::text("about");
pub(super) const USER_CODE: Col = Col::text("user_code");
/// Of a device: 0 waits, 1 allowed, 2 refused. Of a used code: [`REUSED`], somebody tried
/// it again.
pub(super) const STEP: Col = Col::int("step");
pub(super) const POLLED: Col = Col::int("polled");
pub(super) const GAP: Col = Col::int("gap");
pub(super) const USED: Col = Col::bool("used");
pub(super) const EXPIRES: Col = Col::int("expires");
pub(super) const DIGEST: Col = Col::text("digest");
pub(super) const ENDS: Col = Col::int("ends");
pub(super) const MADE: Col = Col::int("made");

const A_ID: Arg = Arg::text("id");
const A_KIND: Arg = Arg::text("kind");
const A_CLIENT: Arg = Arg::text("client");
const A_USER: Arg = Arg::text("user");
const A_TENANT: Arg = Arg::text("tenant");
const A_EPOCH: Arg = Arg::int("epoch");
const A_SCOPE: Arg = Arg::text("scope");
const A_REDIRECT: Arg = Arg::text("redirect");
const A_STATE: Arg = Arg::text("state").optional();
const A_CHALLENGE: Arg = Arg::text("challenge");
const A_NONCE: Arg = Arg::text("nonce").optional();
const A_JKT: Arg = Arg::text("jkt").optional();
const A_SIGNED_IN: Arg = Arg::int("signed_in");
const A_ABOUT: Arg = Arg::text("about");
const A_USER_CODE: Arg = Arg::text("user_code");
const A_STEP: Arg = Arg::int("step");
const A_GAP: Arg = Arg::int("gap");
const A_EXPIRES: Arg = Arg::int("expires");
const A_ENDS: Arg = Arg::int("ends");
const A_DIGEST: Arg = Arg::text("digest");
const A_OLD: Arg = Arg::text("old");
const A_NOW: Arg = Arg::int("now");
const A_MOST: Arg = Arg::int("most");
const A_CURSOR: Arg = Arg::text("cursor").optional();

pub(super) const ADD_CODE: Fun = Fun("add code");
pub(super) const TAKE: Fun = Fun("take code");
pub(super) const SPENT: Fun = Fun("spent code");
pub(super) const MARK: Fun = Fun("mark reused code");
pub(super) const WAITING_ALL: Fun = Fun("waiting devices of client");
pub(super) const WAITING: Fun = Fun("waiting device");
pub(super) const CLAIM: Fun = Fun("claim device");
pub(super) const DECIDE: Fun = Fun("decide device");
pub(super) const DEVICE: Fun = Fun("read device");
pub(super) const POLL: Fun = Fun("poll device");
pub(super) const ADD_GRANT: Fun = Fun("add grant");
pub(super) const GRANT: Fun = Fun("read grant");
pub(super) const ROTATE: Fun = Fun("rotate grant");
pub(super) const END: Fun = Fun("end grant");
pub(super) const CLEAN_CODES: Fun = Fun("clean codes");
pub(super) const CLEAN_GRANTS: Fun = Fun("clean grants");
pub(super) const GRANTS_OF: Fun = Fun("grants of person");
pub(super) const DROP_GRANTS: Fun = Fun("drop grants of person");
pub(super) const DROP_CODES: Fun = Fun("drop codes of person");

pub(crate) const REUSED: i64 = 9;
pub(crate) const ASK: &str = "ask";
pub(crate) const CODE: &str = "code";
pub(crate) const DEVICE_KIND: &str = "device";

pub(crate) fn tables() -> [Table; 2] {
    [
        Table::new(CODES, Tenant::NoTenant)
            .key(ID)
            .column(KIND)
            .column(CLIENT)
            .column(USER)
            .column(TENANT)
            .column(EPOCH)
            .column(SCOPE)
            .column(REDIRECT)
            .column(STATE)
            .column(CHALLENGE)
            .column(NONCE)
            .column(JKT)
            .column(SIGNED_IN)
            .column(ABOUT)
            .column(USER_CODE)
            .column(STEP)
            .column(POLLED)
            .column(GAP)
            .column(USED)
            .column(EXPIRES)
            .index(&[USER_CODE])
            .index(&[USER])
            .index(&[EXPIRES]),
        Table::new(GRANTS, Tenant::NoTenant)
            .key(ID)
            .column(CLIENT)
            .column(USER)
            .column(TENANT)
            .column(EPOCH)
            .column(SCOPE)
            .column(JKT)
            .column(SIGNED_IN)
            .column(DIGEST)
            .column(MADE)
            .column(EXPIRES)
            .column(ENDS)
            .index(&[USER])
            .index(&[EXPIRES]),
    ]
}

const CODE_ROW: [Col; 19] = [
    ID, KIND, CLIENT, USER, TENANT, EPOCH, SCOPE, REDIRECT, STATE, CHALLENGE, NONCE, JKT, SIGNED_IN, ABOUT, USER_CODE, STEP,
    POLLED, GAP, EXPIRES,
];
const GRANT_ROW: [Col; 11] = [ID, CLIENT, USER, TENANT, EPOCH, SCOPE, JKT, SIGNED_IN, DIGEST, EXPIRES, ENDS];

pub(crate) fn functions() -> Vec<Function> {
    let waits = |step: v2_db_use::Step| {
        step.when(ID.eq(A_ID)).when(KIND.eq(DEVICE_KIND)).when(STEP.eq(0)).when(USED.eq(false)).when(EXPIRES.gt(A_NOW))
    };
    vec![
        Function::new(
            ADD_CODE,
            &[
                A_ID, A_KIND, A_CLIENT, A_USER, A_TENANT, A_EPOCH, A_SCOPE, A_REDIRECT, A_STATE, A_CHALLENGE, A_NONCE, A_JKT,
                A_SIGNED_IN, A_ABOUT, A_USER_CODE, A_GAP, A_EXPIRES,
            ],
        )
        .then(
            add(CODES)
                .set(ID.set(A_ID))
                .set(KIND.set(A_KIND))
                .set(CLIENT.set(A_CLIENT))
                .set(USER.set(A_USER))
                .set(TENANT.set(A_TENANT))
                .set(EPOCH.set(A_EPOCH))
                .set(SCOPE.set(A_SCOPE))
                .set(REDIRECT.set(A_REDIRECT))
                .set(STATE.set(A_STATE))
                .set(CHALLENGE.set(A_CHALLENGE))
                .set(NONCE.set(A_NONCE))
                .set(JKT.set(A_JKT))
                .set(SIGNED_IN.set(A_SIGNED_IN))
                .set(ABOUT.set(A_ABOUT))
                .set(USER_CODE.set(A_USER_CODE))
                .set(STEP.set(0))
                .set(POLLED.set(0))
                .set(GAP.set(A_GAP))
                .set(USED.set(false))
                .set(EXPIRES.set(A_EXPIRES)),
        ),
        // `user` is "" for a code of a client: the client brings it, not the person.
        Function::new(TAKE, &[A_ID, A_KIND, A_USER, A_STEP, A_NOW])
            .then(
                take(CODES, 1)
                    .when(ID.eq(A_ID))
                    .when(KIND.eq(A_KIND))
                    .when(any([USER.eq(A_USER), KIND.ne(ASK)]))
                    .when(STEP.eq(A_STEP))
                    .when(USED.eq(false))
                    .when(EXPIRES.gt(A_NOW))
                    .set(USED.set(true)),
            )
            .gives(&CODE_ROW),
        Function::new(SPENT, &[A_ID, A_KIND])
            .then(find(CODES).when(ID.eq(A_ID)).when(KIND.eq(A_KIND)).when(USED.eq(true)).limit(1))
            .gives(&CODE_ROW),
        Function::new(MARK, &[A_ID, A_KIND])
            .then(change(CODES).when(ID.eq(A_ID)).when(KIND.eq(A_KIND)).when(USED.eq(true)).set(STEP.set(REUSED)))
            .gives_count(),
        Function::new(WAITING, &[A_USER_CODE, A_NOW])
            .then(
                find(CODES)
                    .when(USER_CODE.eq(A_USER_CODE))
                    .when(KIND.eq(DEVICE_KIND))
                    .when(STEP.eq(0))
                    .when(USED.eq(false))
                    .when(EXPIRES.gt(A_NOW))
                    .limit(2),
            )
            .gives(&CODE_ROW),
        Function::new(WAITING_ALL, &[A_CLIENT, A_NOW])
            .then(
                count(CODES)
                    .when(CLIENT.eq(A_CLIENT))
                    .when(KIND.eq(DEVICE_KIND))
                    .when(EXPIRES.gt(A_NOW))
                    .named("waiting"),
            )
            .gives_value(counted("waiting")),
        // The first person who opens the code has it: nobody else can answer for it.
        Function::new(CLAIM, &[A_ID, A_USER, A_TENANT, A_NOW])
            .then(
                waits(change(CODES))
                    .when(any([USER.eq(""), USER.eq(A_USER)]))
                    .set(USER.set(A_USER))
                    .set(TENANT.set(A_TENANT)),
            )
            .gives_count(),
        Function::new(DECIDE, &[A_ID, A_USER, A_STEP, A_EPOCH, A_SIGNED_IN, A_NOW])
            .then(
                waits(change(CODES))
                    .when(USER.eq(A_USER))
                    .set(STEP.set(A_STEP))
                    .set(EPOCH.set(A_EPOCH))
                    .set(SIGNED_IN.set(A_SIGNED_IN)),
            )
            .gives_count(),
        Function::new(DEVICE, &[A_ID])
            .then(find(CODES).when(ID.eq(A_ID)).when(KIND.eq(DEVICE_KIND)).when(USED.eq(false)).limit(1))
            .gives(&CODE_ROW),
        Function::new(POLL, &[A_ID, A_NOW, A_GAP])
            .then(change(CODES).when(ID.eq(A_ID)).when(KIND.eq(DEVICE_KIND)).set(POLLED.set(A_NOW)).set(GAP.set(A_GAP))),
        Function::new(
            ADD_GRANT,
            &[A_ID, A_CLIENT, A_USER, A_TENANT, A_EPOCH, A_SCOPE, A_JKT, A_SIGNED_IN, A_DIGEST, A_NOW, A_EXPIRES, A_ENDS, A_MOST],
        )
        .then(count(GRANTS).when(USER.eq(A_USER)).when(EXPIRES.gt(A_NOW)).named("live"))
        .then(check(counted("live"), Sign::Less, A_MOST, "E_CONFLICT", "too many programs"))
        .then(
            add(GRANTS)
                .set(ID.set(A_ID))
                .set(CLIENT.set(A_CLIENT))
                .set(USER.set(A_USER))
                .set(TENANT.set(A_TENANT))
                .set(EPOCH.set(A_EPOCH))
                .set(SCOPE.set(A_SCOPE))
                .set(JKT.set(A_JKT))
                .set(SIGNED_IN.set(A_SIGNED_IN))
                .set(DIGEST.set(A_DIGEST))
                .set(MADE.set(A_NOW))
                .set(EXPIRES.set(A_EXPIRES))
                .set(ENDS.set(A_ENDS)),
        ),
        Function::new(GRANT, &[A_ID]).then(find(GRANTS).when(ID.eq(A_ID)).limit(1)).gives(&GRANT_ROW),
        Function::new(ROTATE, &[A_ID, A_OLD, A_DIGEST, A_NOW, A_EXPIRES])
            .then(
                change(GRANTS)
                    .when(ID.eq(A_ID))
                    .when(DIGEST.eq(A_OLD))
                    .when(EXPIRES.gt(A_NOW))
                    .when(ENDS.gt(A_NOW))
                    .set(DIGEST.set(A_DIGEST))
                    .set(EXPIRES.set(A_EXPIRES)),
            )
            .gives_count(),
        Function::new(END, &[A_ID]).then(remove(GRANTS).when(ID.eq(A_ID))).gives_count(),
        Function::new(CLEAN_CODES, &[A_NOW]).then(remove(CODES).when(EXPIRES.le(A_NOW))).gives_count(),
        Function::new(CLEAN_GRANTS, &[A_NOW])
            .then(remove(GRANTS).when(any([EXPIRES.le(A_NOW), ENDS.le(A_NOW)])))
            .gives_count(),
        Function::new(GRANTS_OF, &[A_TENANT, A_USER, A_CURSOR])
            .then(page(GRANTS, 200, A_CURSOR).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)).by(ID.asc()))
            .gives(&[ID, TENANT, USER, CLIENT, SCOPE, MADE, EXPIRES]),
        Function::new(DROP_GRANTS, &[A_TENANT, A_USER])
            .then(remove(GRANTS).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)))
            .gives_count(),
        Function::new(DROP_CODES, &[A_TENANT, A_USER])
            .then(remove(CODES).when(TENANT.eq(A_TENANT)).when(USER.eq(A_USER)))
            .gives_count(),
    ]
}

/// What `userdata` shows of a person. The codes live for minutes and are only erased.
pub(crate) const SOURCES: &[Source] = &[Source {
    table: "programs with access",
    kept: "",
    page: GRANTS_OF,
    drop: None,
    other: None,
    scoped: false,
    key: ID,
    tenant: Some(TENANT),
    user: USER,
    named: same,
    shown: &[Shown::Text(CLIENT), Shown::Text(SCOPE), Shown::Int(MADE), Shown::Int(EXPIRES)],
}];

#[cfg(test)]
mod tests {
    #[test]
    fn the_plans_have_valid_shapes() {
        v2_db_use::Schema::new("oauth", &super::tables(), &super::functions()).expect("valid");
    }
}
