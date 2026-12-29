//! Runs the steps inside the open transaction and checks the result.

use std::collections::BTreeSet;

use v2_sql::{Dialect, Sqlite};

use crate::error::Error;
use crate::snapshot::{Snapshot, difference, same};
use crate::sql::Sql;
use crate::state::{exec, yes};
use crate::step::Step;

use super::live;

const VIEWS: &str = "SELECT name, sql FROM sqlite_master WHERE type = 'view'";
const TRIGGERS: &str = "SELECT sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1 AND sql IS NOT NULL";
const LINK_CHECK: &str = "PRAGMA foreign_key_check";

/// `expected` is the schema that the database must have after the steps.
pub(super) async fn steps<S: Sql>(
    sql: &mut S,
    steps: &[Step],
    names: &BTreeSet<String>,
    expected: &Snapshot,
) -> Result<(), Error> {
    let rebuilt: Vec<&str> = steps.iter().filter_map(|step| step.rebuild.as_deref()).collect();
    if !rebuilt.is_empty() {
        for row in exec(sql, VIEWS, &[]).await? {
            let [view, text] = <[String; 2]>::try_from(row)
                .map_err(|_| Error::Database("a view row has an unexpected shape".into()))?;
            if let Some(table) = rebuilt.iter().find(|table| mentions(&text, table)) {
                return Err(Error::Plan(format!(
                    "the view {view} reads {table}, which is made new: drop the view, run this again, then \
                     create the view again"
                )));
            }
        }
    }
    // A table that is made new loses its triggers, so they are made again after it.
    let mut triggers = Vec::new();
    for step in steps {
        if let Some(table) = &step.rebuild {
            let found = exec(sql, TRIGGERS, std::slice::from_ref(table)).await?;
            triggers.extend(found.into_iter().filter_map(|mut row| row.pop()));
        }
        exec(sql, &step.sql, &[]).await?;
    }
    for trigger in &triggers {
        exec(sql, trigger, &[]).await?;
    }
    if !rebuilt.is_empty() || steps.iter().any(|step| step.sql.starts_with("DROP TABLE ")) {
        let broken = exec(sql, LINK_CHECK, &[]).await?;
        if let Some(row) = broken.first() {
            let table = row.first().map_or("?", String::as_str);
            return Err(Error::Plan(format!(
                "{} row(s) link to a row that does not exist, the first in {table}: correct the data \
                 (PRAGMA foreign_key_check lists them), then run it again. Nothing was changed",
                broken.len()
            )));
        }
    }
    let found = live::read(sql, names).await?;
    if same(&found, expected) {
        return Ok(());
    }
    Err(Error::Plan(format!(
        "the migration did not produce the expected schema, nothing was changed:\n{}",
        difference(expected, &found)
    )))
}

/// True when `text` has `table` as a word of its own.
fn mentions(text: &str, table: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).any(|word| word.eq_ignore_ascii_case(table))
}

pub(super) async fn occupied<S: Sql>(sql: &mut S, table: &str, column: Option<&str>) -> Result<bool, Error> {
    let filled = column.map_or_else(String::new, |column| format!(" WHERE {} IS NOT NULL", Sqlite.quote(column)));
    let query = format!(
        "SELECT CASE WHEN EXISTS (SELECT 1 FROM {}{filled}) THEN 'true' ELSE 'false' END",
        Sqlite.quote(table)
    );
    Ok(yes(&exec(sql, &query, &[]).await?))
}
