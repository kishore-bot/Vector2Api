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
    Arg, Col, Fun, Function, Param, Row, Sign, Store as Database, Table, Tenant, add, any, change, check, count, counted,
    find, page, remove, take,
};
use v2_sdk::{Error, Uses};
use v2_userdata_contract::{Shown, Source, same};

const CODES: &str = "v2_oauth_codes";
const GRANTS: &str = "v2_oauth_grants";

const ID: Col = Col::text("id");
const KIND: Col = Col::text("kind");
const CLIENT: Col = Col::text("client");
const USER: Col = Col::text("user_id");
const TENANT: Col = Col::text("tenant");
const EPOCH: Col = Col::int("epoch");
const SCOPE: Col = Col::text("scope");
const REDIRECT: Col = Col::text("redirect");
const STATE: Col = Col::text("state").nullable();
const CHALLENGE: Col = Col::text("challenge");
const NONCE: Col = Col::text("nonce").nullable();
const JKT: Col = Col::text("jkt").nullable();
const SIGNED_IN: Col = Col::int("signed_in");
/// The grant that a code makes, or the device row that a question is about.
const ABOUT: Col = Col::text("about");
const USER_CODE: Col = Col::text("user_code");
/// Of a device: 0 waits, 1 allowed, 2 refused. Of a used code: [`REUSED`], somebody tried
/// it again.
const STEP: Col = Col::int("step");
const POLLED: Col = Col::int("polled");
const GAP: Col = Col::int("gap");
const USED: Col = Col::bool("used");
const EXPIRES: Col = Col::int("expires");
const DIGEST: Col = Col::text("digest");
const ENDS: Col = Col::int("ends");
const MADE: Col = Col::int("made");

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

const ADD_CODE: Fun = Fun("add code");
const TAKE: Fun = Fun("take code");
const SPENT: Fun = Fun("spent code");
const MARK: Fun = Fun("mark reused code");
const WAITING: Fun = Fun("waiting device");
const CLAIM: Fun = Fun("claim device");
const DECIDE: Fun = Fun("decide device");
const DEVICE: Fun = Fun("read device");
const POLL: Fun = Fun("poll device");
const ADD_GRANT: Fun = Fun("add grant");
const GRANT: Fun = Fun("read grant");
const ROTATE: Fun = Fun("rotate grant");
const END: Fun = Fun("end grant");
const CLEAN_CODES: Fun = Fun("clean codes");
const CLEAN_GRANTS: Fun = Fun("clean grants");
const GRANTS_OF: Fun = Fun("grants of person");
const DROP_GRANTS: Fun = Fun("drop grants of person");
const DROP_CODES: Fun = Fun("drop codes of person");

/// Live grants of one person; more than any person has programs.
const MOST_GRANTS: i64 = 200;
/// A used code is kept so long after its end, to notice that it is used again.
const MEMORY: i64 = 600;

pub(crate) const REUSED: i64 = 9;
pub(crate) const ASK: &str = "ask";
pub(crate) const CODE: &str = "code";
pub(crate) const DEVICE_KIND: &str = "device";

/// One row of `v2_oauth_codes`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Code {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) client: String,
    pub(crate) user: String,
    pub(crate) tenant: String,
    pub(crate) epoch: i64,
    pub(crate) scope: String,
    pub(crate) redirect: String,
    pub(crate) state: Option<String>,
    pub(crate) challenge: String,
    pub(crate) nonce: Option<String>,
    pub(crate) jkt: Option<String>,
    /// 0: not known.
    pub(crate) signed_in: i64,
    pub(crate) about: String,
    pub(crate) user_code: String,
    pub(crate) step: i64,
    pub(crate) polled: i64,
    pub(crate) gap: i64,
    pub(crate) expires: i64,
}

/// One row of `v2_oauth_grants`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Grant {
    pub(crate) id: String,
    pub(crate) client: String,
    pub(crate) user: String,
    pub(crate) tenant: String,
    pub(crate) epoch: i64,
    pub(crate) scope: String,
    pub(crate) jkt: Option<String>,
    pub(crate) signed_in: i64,
    /// The hash of the newest refresh token.
    pub(crate) digest: String,
    pub(crate) expires: i64,
    pub(crate) ends: i64,
}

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

fn code(row: &Row) -> Result<Code, Error> {
    Ok(Code {
        id: row.get(ID)?,
        kind: row.get(KIND)?,
        client: row.get(CLIENT)?,
        user: row.get(USER)?,
        tenant: row.get(TENANT)?,
        epoch: row.get(EPOCH)?,
        scope: row.get(SCOPE)?,
        redirect: row.get(REDIRECT)?,
        state: row.get(STATE)?,
        challenge: row.get(CHALLENGE)?,
        nonce: row.get(NONCE)?,
        jkt: row.get(JKT)?,
        signed_in: row.get(SIGNED_IN)?,
        about: row.get(ABOUT)?,
        user_code: row.get(USER_CODE)?,
        step: row.get(STEP)?,
        polled: row.get(POLLED)?,
        gap: row.get(GAP)?,
        expires: row.get(EXPIRES)?,
    })
}

fn grant(row: &Row) -> Result<Grant, Error> {
    Ok(Grant {
        id: row.get(ID)?,
        client: row.get(CLIENT)?,
        user: row.get(USER)?,
        tenant: row.get(TENANT)?,
        epoch: row.get(EPOCH)?,
        scope: row.get(SCOPE)?,
        jkt: row.get(JKT)?,
        signed_in: row.get(SIGNED_IN)?,
        digest: row.get(DIGEST)?,
        expires: row.get(EXPIRES)?,
        ends: row.get(ENDS)?,
    })
}

pub(crate) struct Store(pub(crate) Database);

impl Store {
    pub(crate) fn open(uses: Uses, place: usize, entry: &str) -> Result<Self, Error> {
        Database::open(uses, place, entry, "oauth", &tables(), &functions()).map(Self)
    }

    async fn run(&self, fun: Fun, args: &[Param]) -> Result<v2_db_use::Answer, Error> {
        self.0.run(fun, None, None, args).await
    }

    async fn done(&self, fun: Fun, args: &[Param]) -> Result<bool, Error> {
        Ok(self.run(fun, args).await?.count()? > 0)
    }

    async fn codes(&self, fun: Fun, args: &[Param]) -> Result<Vec<Code>, Error> {
        self.run(fun, args).await?.rows()?.iter().map(code).collect()
    }

    pub(crate) async fn add_code(&self, new: &Code) -> Result<(), Error> {
        let args = [
            new.id.as_str().into(),
            new.kind.as_str().into(),
            new.client.as_str().into(),
            new.user.as_str().into(),
            new.tenant.as_str().into(),
            new.epoch.into(),
            new.scope.as_str().into(),
            new.redirect.as_str().into(),
            new.state.as_deref().into(),
            new.challenge.as_str().into(),
            new.nonce.as_deref().into(),
            new.jkt.as_deref().into(),
            new.signed_in.into(),
            new.about.as_str().into(),
            new.user_code.as_str().into(),
            new.gap.into(),
            new.expires.into(),
        ];
        self.run(ADD_CODE, &args).await.map(drop)
    }

    /// Uses it up. Of two calls one gets it. `user`: who may answer a question; a code
    /// of a client and a device do not look at it.
    pub(crate) async fn take(&self, id: &str, kind: &str, user: &str, step: i64, now: i64) -> Result<Option<Code>, Error> {
        let args = [id.into(), kind.into(), user.into(), step.into(), now.into()];
        Ok(self.codes(TAKE, &args).await?.pop())
    }

    /// A code that was used before.
    pub(crate) async fn spent(&self, id: &str, kind: &str) -> Result<Option<Code>, Error> {
        Ok(self.codes(SPENT, &[id.into(), kind.into()]).await?.pop())
    }

    /// Notes that a used code came again. `false`: there is no such code.
    pub(crate) async fn mark_reused(&self, id: &str, kind: &str) -> Result<bool, Error> {
        self.done(MARK, &[id.into(), kind.into()]).await
    }

    /// The device that waits for this code. Two at once: none, so nobody allows a wrong one.
    pub(crate) async fn waiting(&self, user_code: &str, now: i64) -> Result<Option<Code>, Error> {
        let mut found = self.codes(WAITING, &[user_code.into(), now.into()]).await?;
        Ok(if found.len() == 1 { found.pop() } else { None })
    }

    pub(crate) async fn claim(&self, id: &str, user: &str, tenant: &str, now: i64) -> Result<bool, Error> {
        self.done(CLAIM, &[id.into(), user.into(), tenant.into(), now.into()]).await
    }

    /// The answer of the person: 1 allowed, 2 refused.
    pub(crate) async fn decide(
        &self,
        id: &str,
        user: &str,
        step: i64,
        epoch: i64,
        signed_in: i64,
        now: i64,
    ) -> Result<bool, Error> {
        self.done(DECIDE, &[id.into(), user.into(), step.into(), epoch.into(), signed_in.into(), now.into()]).await
    }

    pub(crate) async fn device(&self, id: &str) -> Result<Option<Code>, Error> {
        Ok(self.codes(DEVICE, &[id.into()]).await?.pop())
    }

    pub(crate) async fn polled(&self, id: &str, now: i64, gap: i64) -> Result<(), Error> {
        self.run(POLL, &[id.into(), now.into(), gap.into()]).await.map(drop)
    }

    /// `false`: the person has too many already.
    pub(crate) async fn add_grant(&self, new: &Grant, now: i64) -> Result<bool, Error> {
        let args = [
            new.id.as_str().into(),
            new.client.as_str().into(),
            new.user.as_str().into(),
            new.tenant.as_str().into(),
            new.epoch.into(),
            new.scope.as_str().into(),
            new.jkt.as_deref().into(),
            new.signed_in.into(),
            new.digest.as_str().into(),
            now.into(),
            new.expires.into(),
            new.ends.into(),
            MOST_GRANTS.into(),
        ];
        match self.run(ADD_GRANT, &args).await {
            Ok(_) => Ok(true),
            Err(error) if v2_db_use::reason(&error) == v2_db_use::Reason::Conflict => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub(crate) async fn grant(&self, id: &str) -> Result<Option<Grant>, Error> {
        let rows = self.run(GRANT, &[id.into()]).await?.rows()?;
        rows.first().map(grant).transpose()
    }

    /// The next refresh token in place of `old`. `false`: `old` was used before, or the
    /// grant is over.
    pub(crate) async fn rotate(&self, id: &str, old: &str, new: &str, now: i64, expires: i64) -> Result<bool, Error> {
        self.done(ROTATE, &[id.into(), old.into(), new.into(), now.into(), expires.into()]).await
    }

    pub(crate) async fn end(&self, id: &str) -> Result<(), Error> {
        self.run(END, &[id.into()]).await.map(drop)
    }

    pub(crate) async fn clean(&self, now: i64) -> Result<(), Error> {
        self.run(CLEAN_CODES, &[(now - MEMORY).into()]).await?;
        self.run(CLEAN_GRANTS, &[now.into()]).await.map(drop)
    }

    /// Everything of a person. Gives how many programs had access.
    pub(crate) async fn erase(&self, tenant: &str, user: &str) -> Result<i64, Error> {
        self.run(DROP_CODES, &[tenant.into(), user.into()]).await?;
        self.run(DROP_GRANTS, &[tenant.into(), user.into()]).await?.count()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_plans_have_valid_shapes() {
        v2_db_use::Schema::new("oauth", &super::tables(), &super::functions()).expect("valid");
    }
}
