//! Reads the owned tables of the live database into a [`Snapshot`], with the
//! same catalog query as 1.0.0. Tables that are not in the list are never read.

use std::collections::BTreeSet;

use crate::error::Error;
use crate::module_steps;
use crate::postgres;
use crate::snapshot::Snapshot;
use crate::sql::Sql;

const MAX_TABLES: usize = 1000;
const MAX_ROWS: usize = 10_000;

/// The tables as the history knows them: without what schema steps of modules
/// added to them.
///
/// # Errors
/// The database fails, a table is not a plain table, or the schema is too big.
pub async fn read<S: Sql>(sql: &mut S, tables: &BTreeSet<String>) -> Result<Snapshot, Error> {
    let all = read_all(sql, tables).await?;
    if all.is_empty() {
        return Ok(all);
    }
    let records = module_steps::records(sql).await?;
    Ok(module_steps::hide(all, &records))
}

/// Everything that the database has of these tables.
pub(crate) async fn read_all<S: Sql>(sql: &mut S, tables: &BTreeSet<String>) -> Result<Snapshot, Error> {
    let mut out = Snapshot::new();
    if tables.is_empty() {
        return Ok(out);
    }
    if tables.len() > MAX_TABLES {
        return Err(Error::Plan("too many tables for one migration, split the project".into()));
    }
    let names: Vec<String> = tables.iter().cloned().collect();
    let rows = sql
        .rows(&postgres::catalog_sql(names.len()), &names)
        .await
        .map_err(Error::Database)?;
    if rows.len() > MAX_ROWS {
        return Err(Error::Plan("schema exceeds 10000 entries, split the project".into()));
    }
    for row in rows {
        let [table, kind, name, value] = <[String; 4]>::try_from(row)
            .map_err(|_| Error::Database("catalog row has an unexpected shape".into()))?;
        let entry = out.entry(table.clone()).or_default();
        match kind.as_str() {
            "table" if value == "rp" => {}
            "table" => {
                return Err(Error::Plan(format!(
                    "{table} is not a regular table, check its name in the models"
                )));
            }
            "columns" => {
                entry.columns.insert(name, value);
            }
            "rules" => {
                entry.rules.insert(name, value);
            }
            "indexes" => {
                entry.indexes.insert(name, value);
            }
            _ => return Err(Error::Database("catalog row has an unknown kind".into())),
        }
    }
    Ok(out)
}
