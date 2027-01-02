//! Runs the statements one by one, each noted before and after, and checks the
//! result. A statement that only met a lock is tried again.

use std::collections::BTreeSet;
use std::time::Duration;

use v2_sql::{Dialect, MySql};

use crate::error::Error;
use crate::history::{Revision, digest_parts};
use crate::snapshot::{Snapshot, difference, same};
use crate::sql::Sql;
use crate::state::exec;
use crate::step::Step;

use super::live;

const NOTE: &str = "REPLACE INTO vector2_migration_steps (version, digest, statement, done) VALUES (?, ?, ?, 0)";
const NOTED: &str = "UPDATE vector2_migration_steps SET done = 1 WHERE version = ? AND digest = ?";
const CLEAR: &str = "DELETE FROM vector2_migration_steps WHERE version = ?";
const INSERT: &str = "INSERT IGNORE INTO vector2_migrations (version, checksum) VALUES (?, ?)";
const DELETE: &str = "DELETE FROM vector2_migrations WHERE version = ?";
const AGAIN: u32 = 5;
const FIRST_PAUSE: Duration = Duration::from_millis(250);

async fn note<S: Sql>(sql: &mut S, version: &str, step: &Step) -> Result<String, Error> {
    let digest = digest_parts(&[&step.sql]);
    exec(sql, NOTE, &[version.to_owned(), digest.clone(), step.sql.clone()]).await?;
    Ok(digest)
}

pub(super) async fn patient<S: Sql>(sql: &mut S, statement: &str) -> Result<(), Error> {
    let mut pause = FIRST_PAUSE;
    for tries in 0.. {
        match sql.rows(statement, &[]).await {
            Ok(_) => return Ok(()),
            Err(error) if !sql.is_lock_error(&error) => return Err(Error::Database(error)),
            Err(_) if tries == AGAIN => break,
            Err(_) => {
                sql.pause(pause).await;
                pause *= 2;
            }
        }
    }
    Err(Error::Locked)
}

/// `expected` is the schema that the database must have after the steps.
pub(super) async fn steps<S: Sql>(
    sql: &mut S,
    version: u32,
    steps: &[Step],
    names: &BTreeSet<String>,
    expected: &Snapshot,
) -> Result<(), Error> {
    let version = version.to_string();
    for step in steps {
        let digest = note(sql, &version, step).await?;
        patient(sql, &step.sql).await?;
        exec(sql, NOTED, &[version.clone(), digest]).await?;
    }
    let found = live::read(sql, names).await?;
    if same(&found, expected) {
        return Ok(());
    }
    Err(Error::Plan(format!(
        "the migration did not produce the expected schema. The statements that ran stay; inspect the plan:\n{}",
        difference(expected, &found)
    )))
}

/// The history row. A row that is there already is left alone.
pub(super) async fn record<S: Sql>(sql: &mut S, revision: &Revision) -> Result<(), Error> {
    let args = [revision.body.version.to_string(), revision.checksum.clone()];
    exec(sql, INSERT, &args).await.map(drop)
}

pub(super) async fn finished<S: Sql>(sql: &mut S, version: u32) -> Result<(), Error> {
    exec(sql, CLEAR, &[version.to_string()]).await.map(drop)
}

/// Before a rollback: its statements are noted, then the revision leaves the history.
pub(super) async fn forget<S: Sql>(sql: &mut S, version: u32, steps: &[Step]) -> Result<(), Error> {
    let version = version.to_string();
    if let Some(first) = steps.first() {
        note(sql, &version, first).await?;
    }
    exec(sql, DELETE, &[version]).await.map(drop)
}

pub(super) async fn occupied<S: Sql>(sql: &mut S, table: &str, column: Option<&str>) -> Result<bool, Error> {
    let filled = column.map_or_else(String::new, |column| format!(" WHERE {} IS NOT NULL", MySql.quote(column)));
    let query = format!("SELECT EXISTS (SELECT 1 FROM {}{filled})", MySql.quote(table));
    Ok(super::some(&exec(sql, &query, &[]).await?))
}
