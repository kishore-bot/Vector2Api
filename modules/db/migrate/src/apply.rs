//! Applies pending revisions, or rolls back the last one, in one transaction.
//! Port of 1.0.0 `_execute` and `_ensure_empty`. The caller gives the revisions
//! (read with `history::read_dir`) and the desired snapshot (from `desired`).

use std::collections::BTreeSet;

use v2_sql::Dialect;

use crate::ddl::table_ref;
use crate::error::Error;
use crate::history::{Revision, digest_parts};
use crate::introspect;
use crate::plan::plan;
use crate::postgres as pg;
use crate::snapshot::{Snapshot, difference, same};
use crate::sql::Sql;
use crate::step::{Loss, Risk, Step, describe};

/// What ran, and the steps as they were reviewed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub applied: Vec<u32>,
    pub review: String,
}

/// Applies every revision that the database does not have yet, in one transaction.
/// Steps that are not safe need `approve`, the token from the error.
///
/// # Errors
/// Another migration runs, the history or the schema drifted, the models have
/// changes that no revision records, or a step fails. Nothing is kept then.
///
/// `strict` asks for an approval for every change, as the flavors other than `dev`
/// do (1.0.0 `flavor != "dev"`). In `dev` only steps that are not safe need one.
pub async fn migrate<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    target: &Snapshot,
    approve: Option<&str>,
    strict: bool,
) -> Result<Report, Error> {
    exec(sql, pg::BEGIN, &[]).await?;
    match migrate_inside(sql, d, revisions, target, approve, strict).await {
        Ok(report) => {
            finish(sql).await?;
            Ok(report)
        }
        Err(error) => {
            let _ = exec(sql, pg::ROLLBACK, &[]).await;
            Err(error)
        }
    }
}

/// Undoes the last applied revision. Refused when it would lose stored data.
///
/// # Errors
/// As `migrate`, plus refusals for data that a rollback would delete.
pub async fn rollback<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    approve: Option<&str>,
) -> Result<Report, Error> {
    exec(sql, pg::BEGIN, &[]).await?;
    match rollback_inside(sql, d, revisions, approve).await {
        Ok(report) => {
            finish(sql).await?;
            Ok(report)
        }
        Err(error) => {
            let _ = exec(sql, pg::ROLLBACK, &[]).await;
            Err(error)
        }
    }
}

async fn migrate_inside<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    target: &Snapshot,
    approve: Option<&str>,
    strict: bool,
) -> Result<Report, Error> {
    start(sql).await?;
    let count = recorded(sql, revisions).await?;
    let current = schema_after(revisions, count);
    let names = names_of(revisions, target);
    let live = introspect::read(sql, &names).await?;
    if !same(&live, &current) {
        return Err(Error::Drift(format!(
            "schema drift, the database differs from its history:\n{}",
            difference(&current, &live)
        )));
    }
    if !same(&schema_after(revisions, revisions.len()), target) {
        return Err(Error::Plan(
            "the models have changes that no revision records: generate a new revision first".into(),
        ));
    }
    let mut previous = current;
    let mut changes: Vec<(&Revision, Vec<Step>)> = Vec::new();
    for revision in &revisions[count..] {
        let steps = plan(d, &previous, &revision.body.schema, &revision.body.renames)?;
        previous.clone_from(&revision.body.schema);
        changes.push((revision, steps));
    }
    let pairs = as_pairs(&changes);
    let token = token("migrate", &pairs);
    let required = strict || pairs.iter().any(|(_, steps)| steps.iter().any(|step| step.risk != Risk::Safe));
    let review = review(&pairs);
    gate(approve, &token, required, &review)?;
    let mut applied = Vec::new();
    for (revision, steps) in &changes {
        for step in steps {
            exec(sql, &step.sql, &[]).await?;
        }
        verify(sql, &names, &revision.body.schema).await?;
        let args = [revision.body.version.to_string(), revision.checksum.clone()];
        exec(sql, pg::INSERT_HISTORY, &args).await?;
        applied.push(revision.body.version);
    }
    Ok(Report { applied, review })
}

async fn rollback_inside<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    approve: Option<&str>,
) -> Result<Report, Error> {
    start(sql).await?;
    let count = recorded(sql, revisions).await?;
    if count == 0 {
        return Err(Error::Rollback("no applied migration to roll back".into()));
    }
    if count == 1 {
        return Err(Error::Rollback(
            "the first revision creates every table: write a forward migration instead".into(),
        ));
    }
    let last = &revisions[count - 1];
    let current = &last.body.schema;
    let previous = &revisions[count - 2].body.schema;
    let forward = plan(d, previous, current, &last.body.renames)?;
    if forward.iter().any(|step| step.risk == Risk::Destructive) {
        return Err(Error::Rollback(format!(
            "rollback cannot restore discarded values from {:04}_{}: use a backup or a forward migration",
            last.body.version, last.body.name
        )));
    }
    let names = names_of(revisions, current);
    let live = introspect::read(sql, &names).await?;
    if !same(&live, current) {
        return Err(Error::Drift(format!(
            "schema drift, the database differs from its history:\n{}",
            difference(current, &live)
        )));
    }
    let back = plan(d, current, previous, &last.reverse())?;
    let pairs = [(last, back.as_slice())];
    let token = token("rollback", &pairs);
    gate(approve, &token, true, &review(&pairs))?;
    if back.iter().any(|step| step.loss.is_some()) {
        for table in live.keys() {
            exec(sql, &pg::lock_table(&table_ref(d, table)), &[]).await?;
        }
    }
    for step in &back {
        if let Some(loss) = &step.loss {
            ensure_empty(sql, d, loss).await?;
        }
        exec(sql, &step.sql, &[]).await?;
    }
    verify(sql, &names, previous).await?;
    let version = last.body.version;
    exec(sql, pg::DELETE_HISTORY, &[version.to_string()]).await?;
    Ok(Report { applied: vec![version], review: review(&pairs) })
}

/// Refuses a rollback step that would delete rows, checked on the live table.
async fn ensure_empty<S: Sql>(sql: &mut S, d: &dyn Dialect, loss: &Loss) -> Result<(), Error> {
    let (check, what) = match loss {
        Loss::Table(table) => (
            format!("SELECT EXISTS (SELECT FROM {}) AS occupied", table_ref(d, table)),
            table.clone(),
        ),
        Loss::Column { table, column } => (
            format!(
                "SELECT EXISTS (SELECT FROM {} WHERE {} IS NOT NULL) AS occupied",
                table_ref(d, table),
                d.quote(column)
            ),
            format!("{table}.{column}"),
        ),
        Loss::Type { table, column } => {
            return Err(Error::Rollback(format!(
                "cannot reverse the type change of {table}.{column} safely, write a forward migration"
            )));
        }
    };
    if yes(&exec(sql, &check, &[]).await?) {
        return Err(Error::Rollback(format!(
            "rollback would delete stored data in {what}, preserve it in a forward migration"
        )));
    }
    Ok(())
}

async fn exec<S: Sql>(sql: &mut S, text: &str, args: &[String]) -> Result<Vec<Vec<String>>, Error> {
    sql.rows(text, args).await.map_err(Error::Database)
}

/// Takes the advisory lock, then makes sure the history table exists.
async fn start<S: Sql>(sql: &mut S) -> Result<(), Error> {
    if !yes(&exec(sql, pg::LOCK, &[]).await?) {
        return Err(Error::Busy);
    }
    exec(sql, pg::CREATE_HISTORY, &[]).await.map(|_| ())
}

async fn finish<S: Sql>(sql: &mut S) -> Result<(), Error> {
    exec(sql, pg::COMMIT, &[]).await.map(|_| ())
}

/// The number of applied revisions. They must be the first ones of the chain, with the same checksums.
pub(crate) async fn recorded<S: Sql>(sql: &mut S, revisions: &[Revision]) -> Result<usize, Error> {
    // Before the first migration the history table does not exist yet: nothing is applied.
    if !yes(&exec(sql, pg::TABLE_PRESENT, &[]).await?) {
        return Ok(0);
    }
    let rows = exec(sql, pg::READ_HISTORY, &[]).await?;
    if rows.len() > revisions.len() {
        return Err(Error::History(format!(
            "the database has {} applied revisions but the folder has {}: restore the missing files",
            rows.len(),
            revisions.len()
        )));
    }
    for (row, revision) in rows.iter().zip(revisions) {
        let same = row.len() == 2
            && row[0] == revision.body.version.to_string()
            && row[1] == revision.checksum;
        if !same {
            return Err(Error::History(format!(
                "migration history mismatch at version {}: restore the changed file or the database history",
                revision.body.version
            )));
        }
    }
    Ok(rows.len())
}

async fn verify<S: Sql>(sql: &mut S, names: &BTreeSet<String>, expected: &Snapshot) -> Result<(), Error> {
    let live = introspect::read(sql, names).await?;
    if same(&live, expected) {
        return Ok(());
    }
    Err(Error::Plan(format!(
        "the migration did not produce the expected schema, inspect the plan:\n{}",
        difference(expected, &live)
    )))
}

pub(crate) fn schema_after(revisions: &[Revision], count: usize) -> Snapshot {
    if count == 0 {
        Snapshot::new()
    } else {
        revisions[count - 1].body.schema.clone()
    }
}

/// Every table that the history or the models name: the live read covers them all.
pub(crate) fn names_of(revisions: &[Revision], target: &Snapshot) -> BTreeSet<String> {
    revisions
        .iter()
        .flat_map(|revision| revision.body.schema.keys().cloned())
        .chain(target.keys().cloned())
        .collect()
}

pub(crate) fn yes(rows: &[Vec<String>]) -> bool {
    rows.first().and_then(|row| row.first()).is_some_and(|cell| cell == "t" || cell == "true")
}

fn as_pairs<'a>(changes: &'a [(&'a Revision, Vec<Step>)]) -> Vec<(&'a Revision, &'a [Step])> {
    changes.iter().map(|(revision, steps)| (*revision, steps.as_slice())).collect()
}

/// A digest of the action, every checksum and every step, so an approval covers exactly this plan.
pub(crate) fn token(action: &str, pairs: &[(&Revision, &[Step])]) -> String {
    let mut parts = vec![action.to_owned()];
    for (revision, steps) in pairs {
        parts.push(revision.checksum.clone());
        for step in *steps {
            parts.push(step.sql.clone());
            parts.push(step.risk.to_string());
        }
    }
    let texts: Vec<&str> = parts.iter().map(String::as_str).collect();
    digest_parts(&texts)
}

pub(crate) fn review(pairs: &[(&Revision, &[Step])]) -> String {
    pairs
        .iter()
        .map(|(revision, steps)| {
            format!("{:04}_{}:\n{}", revision.body.version, revision.body.name, describe(steps))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn gate(approve: Option<&str>, token: &str, required: bool, review: &str) -> Result<(), Error> {
    match approve {
        Some(given) if given != token => Err(Error::Stale),
        Some(_) => Ok(()),
        None if required => Err(Error::Approval { token: token.to_owned(), review: review.to_owned() }),
        None => Ok(()),
    }
}
