//! The store: one function for each thing that a flow does. The tables are in `tables.rs`.

use v2_db_use::{Fun, Param, Row, Store as Database};
use v2_sdk::{Error, Uses};

use crate::tables::*;

pub(crate) use crate::tables::{ASK, CODE, DEVICE_KIND, REUSED, SOURCES};

/// Live grants of one person; more than any person has programs.
const MOST_GRANTS: i64 = 200;
/// A used code is kept so long after its end, to notice that it is used again.
const MEMORY: i64 = 600;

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

    /// How many devices of a client have a code that still lives.
    pub(crate) async fn devices(&self, client: &str, now: i64) -> Result<i64, Error> {
        self.run(WAITING_ALL, &[client.into(), now.into()]).await?.value()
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
