//! The open database store: how one function runs, and the counting of an attempt.

use v2_db_use::{Fun, Param, Reason, Store as Database, reason};
use v2_sdk::{Error, Uses};

use super::factors as f;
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

    pub(super) async fn counting(&self, key: &str, policy: Policy, now: i64) -> Result<bool, Error> {
        let open = [key.into(), now.into(), (now - lockout::FORGET).into()];
        self.call(f::OPEN_ATTEMPT, &open).await?;
        // The row stays locked from the count to the commit, so attempts at the
        // same moment go one after the other and none passes the limit.
        self.database
            .transaction(async |transaction| {
                let counted = [key.into(), now.into()];
                if transaction.run(f::COUNT_ATTEMPT, None, &counted).await?.count()? == 0 {
                    return Ok(false);
                }
                let row = transaction.run(f::FAILURES_OF, None, &[key.into()]).await?.row()?;
                let delay = lockout::delay(policy, row.get(FAILURES)?);
                if delay > 0 {
                    transaction.run(f::LOCK, None, &[key.into(), (now + delay).into()]).await?;
                }
                Ok(true)
            })
            .await
    }
}
