//! A database that `create` made has tables and no history. `migrate` takes it
//! over: the revisions that it already equals are only recorded, and otherwise the
//! first plan starts from what the database has, so nothing is made twice and
//! nothing is called drift. It never deletes or converts: a database without a
//! history whose plan would do that is refused, also with `--approve`. On
//! PostgreSQL (which has no `create`), MongoDB and Neo4j indexes and rules made by
//! hand stay (see `kept.rs`); on SQLite and MySQL an approved plan removes them.

use crate::error::Error;
use crate::history::Revision;
use crate::snapshot::{Snapshot, same, same_text};
use crate::state::schema_after;
use crate::step::{Risk, Step};

/// Where the pending revisions start.
#[derive(Debug)]
pub(crate) struct Place {
    /// Revisions that count as applied. More than the history has: they are only
    /// recorded.
    pub count: usize,
    /// The schema that the first pending revision is planned from.
    pub base: Snapshot,
}

/// `recorded` is what the history says, `live` what the database has.
pub(crate) fn place(takes_over: bool, revisions: &[Revision], recorded: usize, live: &Snapshot) -> Place {
    let base = schema_after(revisions, recorded);
    if !takes_over || live.is_empty() {
        return Place { count: recorded, base };
    }
    if recorded > 0 {
        // A takeover that was stopped while it recorded: the database equals a later
        // revision exactly, so those between are only recorded, as it was about to do.
        let later = (recorded + 1..=revisions.len()).find(|count| same(live, &schema_after(revisions, *count)));
        return match later.filter(|_| !same(live, &base)) {
            Some(count) => Place { count, base: schema_after(revisions, count) },
            None => Place { count: recorded, base },
        };
    }
    match (1..=revisions.len()).rev().find(|count| same(live, &schema_after(revisions, *count))) {
        Some(count) => Place { count, base: schema_after(revisions, count) },
        None => Place { count: 0, base: live.clone() },
    }
}

/// Refuses the plan of a database without a history when a step of it loses or
/// converts stored values. `recorded` is what the history says, `live` what the
/// database has and `wanted` what the newest file or the models say.
pub(crate) fn refuse<'a>(
    recorded: usize,
    live: &Snapshot,
    wanted: &Snapshot,
    mut steps: impl Iterator<Item = &'a Step>,
) -> Result<(), Error> {
    if recorded > 0 || live.is_empty() {
        return Ok(());
    }
    if !converts(live, wanted) && !steps.any(|step| step.risk == Risk::Destructive) {
        return Ok(());
    }
    Err(Error::Plan(format!(
        "this database has no history, and making it match would delete or convert stored values:\n{}\n\
         Add them to the models and run vector2 db generate, or remove them by hand, then run vector2 migrate \
         again. Nothing was changed",
        unknown(live, wanted).join("\n")
    )))
}

/// The type of a column text, without what follows it.
fn kind(text: &str) -> &str {
    [" NOT NULL", " DEFAULT ", " GENERATED", " PRIMARY KEY"]
        .iter()
        .filter_map(|word| text.find(word))
        .min()
        .map_or(text, |at| &text[..at])
}

/// Whether a column of the database would get another type.
fn converts(live: &Snapshot, wanted: &Snapshot) -> bool {
    live.iter().any(|(table, has)| {
        wanted.get(table).is_some_and(|want| {
            has.columns.iter().any(|(column, text)| {
                want.columns.get(column).is_some_and(|new| !same_text(kind(new), kind(text)))
            })
        })
    })
}

/// What the database has that `wanted` does not, or has with another type.
fn unknown(live: &Snapshot, wanted: &Snapshot) -> Vec<String> {
    let mut out = Vec::new();
    for (table, has) in live {
        let Some(want) = wanted.get(table) else {
            out.push(format!("  the table {table}"));
            continue;
        };
        for (column, text) in &has.columns {
            match want.columns.get(column) {
                None => out.push(format!("  the column {table}.{column}")),
                Some(new) if !same_text(kind(new), kind(text)) => out.push(format!(
                    "  the type of {table}.{column}: {} here, {} in the models",
                    kind(text),
                    kind(new)
                )),
                Some(_) => {}
            }
        }
    }
    out
}
