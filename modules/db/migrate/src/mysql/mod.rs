//! MySQL 8.0.19+ and MariaDB 10.6+. A statement that changes tables ends the
//! transaction there (<https://dev.mysql.com/doc/refman/8.0/en/implicit-commit.html>),
//! so every step is recorded on its own before and after it runs. Each statement is
//! atomic (<https://dev.mysql.com/doc/refman/8.0/en/atomic-ddl.html>,
//! <https://mariadb.com/docs/server/reference/sql-statements/data-definition/atomic-ddl>), so after a failure the live schema says
//! what is there, and only the rest is planned again. One migration at a time by
//! `GET_LOCK`, held by the connection that migrates.

mod desired;
mod live;
mod plan;
mod run;

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use v2_db::model::Catalog;
use v2_sql::{Dialect, MySql};

use crate::apply::Report;
use crate::database::{Database, Work};
use crate::error::Error;
use crate::history::Revision;
use crate::snapshot::Snapshot;
use crate::sql::Sql;
use crate::state::exec;
use crate::step::{Risk, Step};
use crate::stepped::{self, Stepped};

/// The name is of the database, because the names of `GET_LOCK` are of the server.
const LOCK: &str = "SELECT GET_LOCK(CONCAT('vector2:', LEFT(DATABASE(), 56)), ?)";
const UNLOCK: &str = "SELECT RELEASE_LOCK(CONCAT('vector2:', LEFT(DATABASE(), 56)))";
const PRESENT: &str = "SELECT COUNT(*) FROM information_schema.tables \
    WHERE table_schema = DATABASE() AND table_name = ?";
const SIDES: &str = "SELECT table_name FROM information_schema.tables \
    WHERE table_schema = DATABASE() AND table_name LIKE 'vector2\\_side\\_%'";
const HISTORY: &str = "vector2_migrations";
const JOURNAL: &str = "vector2_migration_steps";
const CREATE_HISTORY: &str = "CREATE TABLE IF NOT EXISTS vector2_migrations (\
    version BIGINT NOT NULL PRIMARY KEY, \
    checksum VARCHAR(64) NOT NULL, \
    applied_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP) ENGINE=InnoDB";
/// One row for each statement of a revision that is not finished.
const CREATE_JOURNAL: &str = "CREATE TABLE IF NOT EXISTS vector2_migration_steps (\
    version BIGINT NOT NULL, \
    digest VARCHAR(64) NOT NULL, \
    statement TEXT NOT NULL, \
    done TINYINT NOT NULL DEFAULT 0, \
    PRIMARY KEY (version, digest)) ENGINE=InnoDB";
const READ_HISTORY: &str =
    "SELECT CAST(version AS CHAR), checksum FROM vector2_migrations ORDER BY version LIMIT 1001";
const UNFINISHED: &str = "SELECT COUNT(*) FROM vector2_migration_steps \
    WHERE version > (SELECT COALESCE(MAX(version), 0) FROM vector2_migrations)";

fn some(rows: &[Vec<String>]) -> bool {
    rows.first().and_then(|row| row.first()).is_some_and(|count| count != "0")
}

async fn present<S: Sql>(sql: &mut S, table: &str) -> Result<bool, Error> {
    Ok(some(&exec(sql, PRESENT, &[table.to_owned()]).await?))
}

impl Database for MySql {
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
        if !present(sql, HISTORY).await? {
            return Ok(Vec::new());
        }
        exec(sql, READ_HISTORY, &[]).await
    }

    async fn live<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<Snapshot, Error> {
        live::read(sql, names).await
    }

    async fn unfinished<S: Sql>(&self, sql: &mut S) -> Result<bool, Error> {
        if !present(sql, JOURNAL).await? || !present(sql, HISTORY).await? {
            return Ok(false);
        }
        Ok(some(&exec(sql, UNFINISHED, &[]).await?))
    }

    async fn lock<S: Sql>(&self, sql: &mut S, wait: Duration) -> Result<(), Error> {
        // The server waits. MariaDB and MySQL take whole seconds here.
        let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        let got = exec(sql, LOCK, &[seconds.to_string()]).await?;
        match got.first().and_then(|row| row.first()).map(String::as_str) {
            Some("1") => Ok(()),
            Some("0") => Err(Error::Busy),
            _ => Err(Error::Database("GET_LOCK gave no answer".into())),
        }
    }

    async fn unlock<S: Sql>(&self, sql: &mut S, _ok: bool) -> Result<(), Error> {
        // The lock also ends with the connection.
        let _ = sql.rows(UNLOCK, &[]).await;
        Ok(())
    }

    async fn repair<S: Sql>(&self, sql: &mut S, names: &BTreeSet<String>) -> Result<(), Error> {
        crate::aside::repair(self, sql, names).await
    }

    async fn apply<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        stepped::apply(self, sql, work).await
    }

    async fn rollback<S: Sql>(&self, sql: &mut S, work: Work<'_>) -> Result<Report, Error> {
        stepped::rollback(self, sql, work).await
    }
}

impl Stepped for MySql {
    async fn create_history<S: Sql>(&self, sql: &mut S) -> Result<(), Error> {
        exec(sql, CREATE_HISTORY, &[]).await?;
        exec(sql, CREATE_JOURNAL, &[]).await.map(drop)
    }

    async fn record<S: Sql>(&self, sql: &mut S, revision: &Revision) -> Result<(), Error> {
        run::record(sql, revision).await
    }

    async fn run<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let version = revision.body.version;
        run::steps(sql, version, steps, names, &revision.body.schema).await?;
        run::record(sql, revision).await?;
        run::finished(sql, version).await
    }

    async fn undo<S: Sql>(
        &self,
        sql: &mut S,
        revision: &Revision,
        previous: &Snapshot,
        steps: &[Step],
        names: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let version = revision.body.version;
        // Out of the history first: a stop half way then reads as this revision not
        // finished, which `migrate` completes.
        run::forget(sql, version, steps).await?;
        run::steps(sql, version, steps, names, previous).await?;
        run::finished(sql, version).await
    }

    const ASIDE: bool = true;

    async fn exists<S: Sql>(&self, sql: &mut S, table: &str) -> Result<bool, Error> {
        present(sql, table).await
    }

    async fn sides<S: Sql>(&self, sql: &mut S) -> Result<Vec<String>, Error> {
        Ok(exec(sql, SIDES, &[]).await?.into_iter().flatten().collect())
    }

    async fn rename<S: Sql>(&self, sql: &mut S, from: &str, to: &str) -> Result<(), Error> {
        // The links that point to the table follow its name.
        let statement = format!("RENAME TABLE {} TO {}", MySql.quote(from), MySql.quote(to));
        exec(sql, &statement, &[]).await.map(drop)
    }

    fn drop_steps(&self, tables: &[String]) -> Vec<Step> {
        // In one statement, so their links between each other are no obstacle.
        let names: Vec<String> = tables.iter().map(|table| MySql.quote(table)).collect();
        vec![Step::new(format!("DROP TABLE {}", names.join(", ")), Risk::Destructive, "drops the empty tables")]
    }

    async fn drop_empty<S: Sql>(&self, sql: &mut S, steps: &[Step]) -> Result<(), Error> {
        for step in steps {
            exec(sql, &step.sql, &[]).await?;
        }
        Ok(())
    }

    fn own_link(&self, step: &Step, table: &str) -> bool {
        step.sql.starts_with(&format!("ALTER TABLE {} DROP FOREIGN KEY ", MySql.quote(table)))
    }

    async fn occupied<S: Sql>(&self, sql: &mut S, table: &str, column: Option<&str>) -> Result<bool, Error> {
        run::occupied(sql, table, column).await
    }
}
