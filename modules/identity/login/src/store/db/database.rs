//! The open database store: how one function runs, and the counting of an attempt.

use v2_db_use::{Fun, Param, Reason, Store as Database, reason};
use v2_sdk::{Error, Uses};

use super::keys as k;
use super::rows;
use super::users::USER_BY_ID;
use super::tables::FAILURES;
use super::{OWNER, functions_of_module, tables_of_module};
use crate::rules::lockout::{self, Policy};
use crate::store::StoreError;

pub(crate) struct DbStore {
    pub(super) database: Database,
}

impl DbStore {
    /// `place`: where `db.load/1` stands in `uses` of module.toml.
    pub(crate) fn open(uses: Uses, place: usize, entry: &str) -> Result<Self, Error> {
        let database = Database::open(uses, place, entry, OWNER, &tables_of_module(), &functions_of_module())?;
        Ok(Self { database })
    }

    pub(super) async fn call(&self, fun: Fun, args: &[Param]) -> Result<v2_db_use::Answer, Error> {
        self.database.run(fun, None, None, args).await
    }

    /// A function that gives how many rows it changed.
    pub(super) async fn count(&self, fun: Fun, args: &[Param]) -> Result<i64, StoreError> {
        Ok(self.call(fun, args).await?.count()?)
    }

    pub(super) async fn done(&self, fun: Fun, args: &[Param]) -> Result<bool, StoreError> {
        Ok(self.count(fun, args).await? > 0)
    }

    /// A function that may refuse because a unique value or a limit is reached.
    pub(super) async fn fits(&self, fun: Fun, args: &[Param]) -> Result<bool, StoreError> {
        match self.call(fun, args).await {
            Ok(_) => Ok(true),
            Err(error) if reason(&error) == Reason::Conflict => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// A function of an admin on one account that also ends its sessions: its number,
    /// and the new epoch. `None`: no such account of this tenant.
    pub(super) async fn ended_by_admin(
        &self,
        fun: Fun,
        tenant: &str,
        id: &str,
        until: i64,
    ) -> Result<Option<(i64, i64)>, StoreError> {
        let done = self.database.transaction(async |transaction| {
            let args = [id.into(), tenant.into(), until.into()];
            let number: i64 = transaction.run(fun, None, &args).await?.value()?;
            // The row is locked by now: this is the epoch that was written.
            let account = transaction.run(USER_BY_ID, None, &[id.into()]).await?;
            Ok((number, account))
        });
        match done.await {
            Ok((number, account)) => Ok(rows::accounts(account)?.pop().map(|account| (number, account.epoch))),
            Err(error) if reason(&error) == Reason::Conflict => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) async fn counting(&self, key: &str, policy: Policy, now: i64) -> Result<bool, Error> {
        let open = [key.into(), now.into(), (now - lockout::FORGET).into()];
        self.call(k::OPEN_ATTEMPT, &open).await?;
        // The row stays locked from the count to the commit, so attempts at the
        // same moment go one after the other and none passes the limit.
        self.database
            .transaction(async |transaction| {
                let counted = [key.into(), now.into()];
                if transaction.run(k::COUNT_ATTEMPT, None, &counted).await?.count()? == 0 {
                    return Ok(false);
                }
                let row = transaction.run(k::FAILURES_OF, None, &[key.into()]).await?.row()?;
                let delay = lockout::delay(policy, row.get(FAILURES)?);
                if delay > 0 {
                    transaction.run(k::LOCK, None, &[key.into(), (now + delay).into()]).await?;
                }
                Ok(true)
            })
            .await
    }
}
