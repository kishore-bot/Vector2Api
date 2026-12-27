//! PostgreSQL: one transaction for each revision, an advisory lock, and indexes
//! built beside the traffic. The work is in `apply`, `rollback` and `index`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use v2_db::fixed::DdlStep;
use v2_db::model::Catalog;
use v2_sql::Postgres;

use crate::apply::{self, Report};
use crate::database::{Database, Work};
use crate::error::Error;
use crate::kept::Kept;
use crate::snapshot::Snapshot;
use crate::sql::Sql;
use crate::state::{Open, exec, yes};
use crate::step::Step;
use crate::{introspect, lock, module_steps, postgres as pg, rollback};

impl Database for Postgres {
    async fn prepare<S: Sql>(&self, sql: &mut S) -> Result<(), Error> {
        // The texts of the catalog name a table with its schema when it is not in the
        // search path. A role with a path of its own would then see a drift that is not there.
        exec(sql, pg::PATH, &[]).await.map(drop)
    }

    fn desired(&self, catalog: &Catalog) -> Result<Snapshot, Error> {
        crate::desired::build(catalog, self)
    }

    fn plan(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        renames: &BTreeMap<String, String>,
    ) -> Result<Vec<Step>, Error> {
        crate::plan::plan(self, before, after, renames)
    }

    async fn history<S: Sql>(&self, sql: &mut S) -> Result<Vec<Vec<String>>, Error> {
        // Before the first migration the history table does not exist yet.
        if !yes(&exec(sql, pg::TABLE_PRESENT, &[]).await?) {
            return Ok(Vec::new());
        }
        exec(sql, pg::READ_HISTORY, &[]).await
    }

    async fn live<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
        introspect::read(sql, names).await
    }

    async fn open_indexes<S: Sql>(&self, sql: &mut S) -> Result<Vec<Open>, Error> {
        crate::state::open_indexes(sql).await
    }

    async fn module_steps<'a, S: Sql>(
        &self,
        sql: &mut S,
        steps: &'a [DdlStep],
    ) -> Result<Vec<&'a DdlStep>, Error> {
        module_steps::pending(sql, steps).await
    }

    fn keeps(&self) -> bool {
        true
    }

    async fn kept<S: Sql>(&self, sql: &mut S) -> Result<Kept, Error> {
        if !yes(&exec(sql, pg::KEPT_PRESENT, &[]).await?) {
            return Ok(Kept::new());
        }
        exec(sql, pg::READ_KEPT, &[])
            .await?
            .into_iter()
            .map(|row| {
                let bad = || Error::History("the table vector2_kept has a row that is not ours".into());
                <[String; 2]>::try_from(row).map(|[table, name]| (table, name)).map_err(|_| bad())
            })
            .collect()
    }

    async fn keep<S: Sql>(&self, sql: &mut S, kept: &Kept) -> Result<(), Error> {
        exec(sql, pg::CREATE_KEPT, &[]).await?;
        for (table, name) in kept {
            exec(sql, pg::INSERT_KEPT, &[table.clone(), name.clone()]).await?;
        }
        Ok(())
    }

    async fn lock<S: Sql>(&self, sql: &mut S, wait: Duration) -> Result<(), Error> {
        lock::acquire(sql, wait).await
    }

    async fn unlock<S: Sql>(&self, sql: &mut S, _ok: bool) -> Result<(), Error> {
        lock::release(sql).await;
        Ok(())
    }

    async fn apply<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        apply::locked(sql, self, work.revisions, work.target, work.approve, work.options).await
    }

    async fn rollback<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        rollback::locked(sql, self, work.revisions, work.approve, work.options).await
    }
}
