//! The book in the database: it lives over a restart and counts for all workers.

use v2_db_use::{Fun, Param, Reason, Row, Store, reason};
use v2_sdk::Error;

use super::tables::*;
use super::{Allowance, Book, Claim};
use crate::errors::{invalid, odd};
use crate::memo::{Run, State};

pub(crate) struct DbBook {
    pub(crate) store: Store,
}

fn run_of(row: &Row) -> Result<Run, Error> {
    let body: String = row.get(BODY)?;
    let state: String = row.get(STATE)?;
    Ok(Run {
        id: row.get(ID)?,
        user: row.get(USER)?,
        agent: row.get(AGENT)?,
        state: State::parse(&state).ok_or_else(|| odd("db.run/1"))?,
        digest: row.get(DIGEST)?,
        body: serde_json::from_str(&body).map_err(|_| invalid("This stored run cannot be read."))?,
    })
}

fn body_of(run: &Run) -> Result<String, Error> {
    serde_json::to_string(&run.body).map_err(|_| invalid("The run cannot be stored."))
}

impl DbBook {
    /// Removes one block of old rows of one table, and says how many were found.
    async fn clean_block(&self, find: Fun, drop: Fun, limit: Param, most: i64) -> Result<i64, Error> {
        let found = self.store.run(find, None, None, &[limit.clone(), most.into()]).await?.rows()?;
        let ids = found.iter().map(|row| row.get::<String>(ID)).collect::<Result<Vec<_>, _>>()?;
        let many = i64::try_from(ids.len()).unwrap_or(most);
        if many > 0 {
            self.store.run(drop, None, None, &[ids.into(), limit]).await?;
        }
        Ok(many)
    }

    async fn count(&self, tenant: &str, fun: Fun, args: &[Param]) -> Result<i64, Error> {
        let args: Vec<Param> = [tenant.into()].into_iter().chain(args.iter().cloned()).collect();
        match self.store.run(fun, None, None, &args).await {
            Ok(answer) => answer.count(),
            // An id that no row can have.
            Err(error) if reason(&error) == Reason::Invalid => Ok(0),
            Err(error) => Err(error),
        }
    }
}

impl Book for DbBook {
    async fn create(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<String, Error> {
        let args = [
            tenant.into(),
            run.user.as_str().into(),
            run.agent.as_str().into(),
            token.into(),
            lease.into(),
            body_of(run)?.into(),
        ];
        self.store.run(CREATE, None, None, &args).await?.row()?.get(ID)
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<Run>, Error> {
        match self.store.run(GET, None, None, &[tenant.into(), id.into()]).await {
            Ok(answer) => answer.rows()?.first().map(run_of).transpose(),
            Err(error) if reason(&error) == Reason::Invalid => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn save(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<bool, Error> {
        let args = [
            run.id.as_str().into(),
            token.into(),
            run.state.name().into(),
            run.digest.as_str().into(),
            lease.into(),
            body_of(run)?.into(),
        ];
        Ok(self.count(tenant, SAVE, &args).await? == 1)
    }

    async fn claim(&self, tenant: &str, run: &Run, claim: Claim, token: &str, lease: i64) -> Result<bool, Error> {
        let id: Param = run.id.as_str().into();
        let count = match claim {
            Claim::Yes => {
                let args = [id, run.digest.as_str().into(), token.into(), lease.into()];
                self.count(tenant, CLAIM_YES, &args).await?
            }
            other => {
                let fun = match other {
                    Claim::No => CLAIM_NO,
                    Claim::Late => CLAIM_LATE,
                    _ => CLAIM_DEAD,
                };
                self.count(tenant, fun, &[id, token.into(), lease.into()]).await?
            }
        };
        Ok(count == 1)
    }

    async fn decide(&self, tenant: &str, id: &str, digest: &str, yes: bool, seconds: i64) -> Result<bool, Error> {
        let state = if yes { State::Approved } else { State::Declined };
        let args = [id.into(), digest.into(), state.name().into(), seconds.into()];
        Ok(self.count(tenant, DECIDE, &args).await? == 1)
    }

    async fn stop(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error> {
        Ok(self.count(tenant, STOP, &[id.into(), user.into()]).await? == 1)
    }

    async fn waiting(&self, tenant: &str, user: Option<&str>) -> Result<Vec<Run>, Error> {
        let answer = match user {
            Some(user) => self.store.run(WAITING_OF, None, None, &[tenant.into(), user.into()]).await?,
            None => self.store.run(WAITING, None, None, &[tenant.into()]).await?,
        };
        answer.rows()?.iter().map(run_of).collect()
    }

    async fn unfinished(&self, tenant: &str, user: &str) -> Result<Vec<Run>, Error> {
        let answer = self.store.run(UNFINISHED, None, None, &[tenant.into(), user.into()]).await?;
        answer.rows()?.iter().map(run_of).collect()
    }

    async fn remove(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error> {
        Ok(self.count(tenant, FORGET, &[id.into(), user.into()]).await? == 1)
    }

    async fn clean(&self, keep: i64, before_day: i64, most: i64) -> Result<i64, Error> {
        let back = -keep;
        let runs = self.clean_block(OLD_RUNS, DROP_OLD_RUNS, back.into(), most).await?;
        let spend = self.clean_block(OLD_SPEND, DROP_OLD_SPEND, before_day.into(), most).await?;
        Ok(runs.max(spend).max(self.clean_notes(most).await?))
    }

    async fn reserve(&self, tenant: &str, day: i64, allow: &Allowance<'_>, tokens: i64) -> Result<bool, Error> {
        if tokens > allow.tokens {
            return Ok(false);
        }
        let row = [tenant.into(), allow.who.into(), day.into()];
        self.store.run(DAY_ROW, None, None, &row).await?;
        let args = [
            allow.who.into(),
            day.into(),
            tokens.into(),
            (allow.tokens - tokens).into(),
            allow.calls.into(),
        ];
        Ok(self.count(tenant, RESERVE, &args).await? == 1)
    }

    async fn settle(&self, tenant: &str, day: i64, who: &str, change: i64) -> Result<(), Error> {
        self.count(tenant, SETTLE, &[who.into(), day.into(), change.into()]).await.map(drop)
    }

    async fn release(&self, tenant: &str, day: i64, who: &str, tokens: i64) -> Result<(), Error> {
        self.count(tenant, RELEASE, &[who.into(), day.into(), (-tokens).into()]).await.map(drop)
    }
}
