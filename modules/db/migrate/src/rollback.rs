//! Undoes the last applied revision, in one transaction. It is refused when it
//! would delete stored values.

use v2_sql::{Dialect, Postgres};

use crate::apply::{Report, gate, review, token, verify};
use crate::ddl::table_ref;
use crate::error::Error;
use crate::history::Revision;
use crate::introspect;
use crate::kept;
use crate::lock;
use crate::module_steps;
use crate::options::Options;
use crate::plan::plan;
use crate::postgres as pg;
use crate::snapshot::{difference, same};
use crate::sql::Sql;
use crate::state::{exec, names_of, open_indexes, recorded, yes};
use crate::step::{Loss, Risk};

/// Undoes the last applied revision. Always needs an approval.
///
/// # Errors
/// As `migrate`, plus refusals for data that a rollback would delete.
pub async fn rollback<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    approve: Option<&str>,
    options: &Options,
) -> Result<Report, Error> {
    lock::acquire(sql, options.wait).await?;
    let result = locked(sql, d, revisions, approve, options).await;
    lock::release(sql).await;
    result
}

/// `rollback` for a caller that holds the lock already.
pub(crate) async fn locked<S: Sql>(
    sql: &mut S,
    d: &dyn Dialect,
    revisions: &[Revision],
    approve: Option<&str>,
    options: &Options,
) -> Result<Report, Error> {
    let count = recorded(&Postgres, sql, revisions).await?;
    if count == 0 {
        return Err(Error::Rollback("no applied migration to roll back".into()));
    }
    if count == 1 {
        return Err(Error::Rollback(
            "the first revision creates every table: write a forward migration instead".into(),
        ));
    }
    if !open_indexes(sql).await?.is_empty() {
        return Err(Error::Rollback(
            "indexes of the last migration are still to be built: run vector2 migrate first".into(),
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
    let kept = kept::stored(&Postgres, sql, revisions, current, count, &live).await?;
    let live = kept::strip(live, &kept, false);
    if !same(&live, current) {
        return Err(Error::Drift(format!(
            "schema drift, the database differs from its history:\n{}",
            difference(current, &live)
        )));
    }
    let mut back = plan(d, current, previous, &last.reverse())?;
    // It runs in one transaction, so an index is built the plain way, which is not safe.
    for step in &mut back {
        if step.alone.take().is_some() {
            step.sql = step.plain_sql();
            step.risk = Risk::Review;
            step.reason = "build index, writes wait".into();
        }
    }
    let pairs = [(last, back.as_slice())];
    let review = review(&pairs, options);
    gate(approve, &token("rollback", &pairs), true, &review)?;
    let version = last.body.version;
    let (now_kept, moved) = kept::renamed(&kept, &last.reverse());
    lock::transaction(sql, options, async |sql| {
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
        module_steps::follow(sql, previous, &last.reverse()).await?;
        kept::follow(sql, &moved).await?;
        verify(sql, &names, previous, &[], &now_kept).await?;
        exec(sql, pg::DELETE_HISTORY, &[version.to_string()]).await.map(|_| ())
    })
    .await?;
    Ok(Report { applied: vec![version], adopted: 0, built: Vec::new(), steps: Vec::new(), review })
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
