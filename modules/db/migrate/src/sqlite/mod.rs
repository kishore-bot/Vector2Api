//! SQLite: the whole run is one `BEGIN IMMEDIATE` transaction, which is also the
//! lock, so a run that fails keeps nothing. What ALTER cannot do is done as SQLite's
//! own documentation says (<https://sqlite.org/lang_altertable.html>): new table,
//! copy, drop, rename, then a check of the links. Links are not enforced while this
//! runs; `PRAGMA foreign_keys` can only change outside a transaction.

mod desired;
mod live;
mod plan;
mod run;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use v2_db::model::Catalog;
use v2_sql::Sqlite;

use crate::apply::Report;
use crate::database::{Database, Work};
use crate::error::Error;
use crate::history::Revision;
use crate::snapshot::Snapshot;
use crate::sql::Sql;
use crate::state::{exec, yes};
use crate::step::Step;
use crate::stepped::{self, Stepped};

const NO_LINKS: &str = "PRAGMA foreign_keys = OFF";
const LINKS: &str = "PRAGMA foreign_keys = ON";
/// The waiting is done here, so that all of it counts for `migrate_wait`.
const NO_WAIT: &str = "PRAGMA busy_timeout = 0";
/// A commit may meet a reader for a moment.
const SHORT_WAIT: &str = "PRAGMA busy_timeout = 5000";
const BEGIN: &str = "BEGIN IMMEDIATE";
const COMMIT: &str = "COMMIT";
const ROLLBACK: &str = "ROLLBACK";
const PRESENT: &str = "SELECT CASE WHEN EXISTS (SELECT 1 FROM sqlite_master \
    WHERE type = 'table' AND name = 'vector2_migrations') THEN 'true' ELSE 'false' END";
const CREATE_HISTORY: &str = "CREATE TABLE IF NOT EXISTS \"vector2_migrations\" (\
    version INTEGER PRIMARY KEY, \
    checksum TEXT NOT NULL, \
    applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)";
const READ_HISTORY: &str =
    "SELECT CAST(version AS TEXT), checksum FROM \"vector2_migrations\" ORDER BY version LIMIT 1001";
const INSERT_HISTORY: &str =
    "INSERT INTO \"vector2_migrations\" (version, checksum) VALUES (CAST(?1 AS INTEGER), ?2)";
const DELETE_HISTORY: &str = "DELETE FROM \"vector2_migrations\" WHERE version = CAST(?1 AS INTEGER)";
const FIRST_POLL: Duration = Duration::from_millis(100);
const LONGEST_POLL: Duration = Duration::from_secs(1);

impl Database for Sqlite {
    fn desired(&self, catalog: &Catalog) -> Result<Snapshot, Error> {
        desired::build(catalog)
    }

    fn plan(
        &self,
        before: &Snapshot,
        after: &Snapshot,
        renames: &BTreeMap<String, String>,
    ) -> Result<Vec<Step>, Error> {
        plan::plan(before, after, renames)
    }

    async fn history<S: Sql>(&self, sql: &mut S) -> Result<Vec<Vec<String>>, Error> {
        if !yes(&exec(sql, PRESENT, &[]).await?) {
            return Ok(Vec::new());
        }
        exec(sql, READ_HISTORY, &[]).await
    }

    async fn live<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
        live::read(sql, names).await
    }

    async fn lock<S: Sql>(&self, sql: &mut S, wait: Duration) -> Result<(), Error> {
        exec(sql, NO_LINKS, &[]).await?;
        // A failure from here on turns the links on again below.
        let _ = sql.rows(NO_WAIT, &[]).await;
        let mut waited = Duration::ZERO;
        let mut poll = FIRST_POLL;
        let failed = loop {
            match sql.rows(BEGIN, &[]).await {
                Ok(_) => {
                    // Not worth a failure: the transaction is open now.
                    let _ = sql.rows(SHORT_WAIT, &[]).await;
                    return Ok(());
                }
                Err(error) if !sql.is_lock_error(&error) => break Error::Database(error),
                Err(_) if waited >= wait => break Error::Busy,
                Err(_) => {
                    let pause = poll.min(wait - waited);
                    sql.pause(pause).await;
                    waited += pause;
                    poll = (poll * 2).min(LONGEST_POLL);
                }
            }
        };
        let _ = sql.rows(LINKS, &[]).await;
        Err(failed)
    }

    async fn unlock<S: Sql>(&self, sql: &mut S, ok: bool) -> Result<(), Error> {
        let kept = if ok { exec(sql, COMMIT, &[]).await.map(drop) } else { Ok(()) };
        if !ok || kept.is_err() {
            let _ = sql.rows(ROLLBACK, &[]).await;
        }
        // On every path: the connection never goes on without its links.
        let _ = sql.rows(LINKS, &[]).await;
        kept
    }

    async fn apply<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        stepped::apply(self, sql, work).await
    }

    async fn rollback<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        stepped::rollback(self, sql, work).await
    }
}

impl Stepped for Sqlite {
    async fn create_history<S: Sql>(&self, sql: &mut S) -> Result<(), Error> {
        exec(sql, CREATE_HISTORY, &[]).await.map(drop)
    }

    async fn record<S: Sql>(&self, sql: &mut S, revision: &Revision) -> Result<(), Error> {
        let args = [revision.body.version.to_string(), revision.checksum.clone()];
        exec(sql, INSERT_HISTORY, &args).await.map(drop)
    }

    async fn run<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> Result<(), Error> {
        run::steps(sql, steps, names, &revision.body.schema).await?;
        self.record(sql, revision).await
    }

    async fn undo<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        previous: &Snapshot,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> Result<(), Error> {
        run::steps(sql, steps, names, previous).await?;
        exec(sql, DELETE_HISTORY, &[revision.body.version.to_string()]).await.map(drop)
    }

    async fn occupied<S: Sql>(&self, sql: &mut S, table: &str, column: Option<&str>) -> Result<bool, Error> {
        run::occupied(sql, table, column).await
    }
}
