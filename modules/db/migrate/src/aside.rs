//! The tables that a rollback would drop, for a database without one transaction
//! over its statements. Each is first renamed to a side name, where nothing
//! writes, and looked at there: a row that was written after the first look is
//! not lost. A stop half way leaves a side name, which the next run repairs.

use std::collections::BTreeSet;

use crate::error::Error;
use crate::history::digest_parts;
use crate::sql::Sql;
use crate::step::{Loss, Risk, Step};
use crate::stepped::Stepped;

/// How every side name starts.
pub(crate) const SIDE: &str = "vector2_side_";

/// The side name of a table: the same every time, at most 62 characters, and
/// still says which table it is.
pub(crate) fn side_of(table: &str) -> String {
    let start: String = table.chars().take(40).collect();
    let mark: String = digest_parts(&[table]).chars().take(8).collect();
    format!("{SIDE}{start}_{mark}")
}

/// The refusal of a rollback that would delete values.
pub(crate) fn refused(what: &str) -> Error {
    Error::Rollback(format!("rollback would delete stored data in {what}, preserve it in a forward migration"))
}

/// Gives a table that a stopped rollback set aside its name again.
pub(crate) async fn repair<D: Stepped, S: Sql>(d: &D, sql: &mut S, names: &BTreeSet<String>) -> Result<(), Error> {
    let there = d.sides(sql).await?;
    if there.is_empty() {
        return Ok(());
    }
    for table in names.iter().filter(|table| there.contains(&side_of(table))) {
        back(d, sql, table).await?;
    }
    Ok(())
}

/// The side name back to `table`. When the app made the table again (MongoDB does
/// at a write), neither of the two is ever dropped with a value in it.
async fn back<D: Stepped, S: Sql>(d: &D, sql: &mut S, table: &str) -> Result<(), Error> {
    let side = side_of(table);
    if !d.exists(sql, table).await? {
        return d.rename(sql, &side, table).await;
    }
    if !d.occupied(sql, &side, None).await? {
        return d.drop_empty(sql, &d.drop_steps(std::slice::from_ref(&side))).await;
    }
    Err(Error::Rollback(format!(
        "{table} and {side} both hold data: a rollback was stopped while the app was writing. Move the data of \
         {side} into {table}, remove {side}, then run again"
    )))
}

/// Renames each table of `gone` to its side name, and gives every name back when
/// one of them holds a value or a statement fails: the history still says that the
/// tables are there, so nothing else would notice that one is not.
pub(crate) async fn set_aside<D: Stepped, S: Sql>(d: &D, sql: &mut S, gone: &[String]) -> Result<(), Error> {
    let Err(mut failed) = look(d, sql, gone).await else { return Ok(()) };
    for table in gone {
        // What cannot be given back now is repaired by the next run.
        let there = d.exists(sql, &side_of(table)).await;
        if matches!(there, Ok(true))
            && let Err(error @ Error::Rollback(_)) = back(d, sql, table).await
        {
            failed = error;
        }
    }
    Err(failed)
}

async fn look<D: Stepped, S: Sql>(d: &D, sql: &mut S, gone: &[String]) -> Result<(), Error> {
    for table in gone {
        d.rename(sql, table, &side_of(table)).await?;
    }
    for table in gone {
        if d.occupied(sql, &side_of(table), None).await? {
            return Err(refused(table));
        }
    }
    Ok(())
}

/// The tables that these steps drop.
pub(crate) fn gone(steps: &[Step]) -> Vec<String> {
    steps
        .iter()
        .filter(|step| step.risk == Risk::Destructive)
        .filter_map(|step| match &step.loss {
            Some(Loss::Table(table)) => Some(table.clone()),
            _ => None,
        })
        .collect()
}

/// The steps once the tables of `gone` stand under their side names: theirs are
/// left out, and the side names are dropped at the end.
pub(crate) fn steps_without<D: Stepped>(d: &D, steps: Vec<Step>, gone: &[String]) -> Vec<Step> {
    if gone.is_empty() {
        return steps;
    }
    let of_gone = |step: &Step| {
        let dropped = matches!(&step.loss, Some(Loss::Table(table)) if gone.contains(table));
        dropped || gone.iter().any(|table| d.own_link(step, table))
    };
    let mut out: Vec<Step> = steps.into_iter().filter(|step| !of_gone(step)).collect();
    let sides: Vec<String> = gone.iter().map(|table| side_of(table)).collect();
    out.extend(d.drop_steps(&sides));
    out
}
