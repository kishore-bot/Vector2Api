//! Renames that the developer names: `old=new` for a table, `table.old=new` for a
//! column. Only what is named changes; names are never guessed from similarity.

use std::collections::{BTreeMap, BTreeSet};

use v2_sql::Dialect;

use crate::ddl;
use crate::error::Error;
use crate::names;
use crate::snapshot::Snapshot;
use crate::step::{Breaks, Risk, Step};

/// The snapshot as it is after the renames, and the rename steps (in order).
pub fn renamed(
    d: &dyn Dialect,
    before: &Snapshot,
    after: &Snapshot,
    renames: &BTreeMap<String, String>,
) -> Result<(Snapshot, Vec<Step>), Error> {
    let tables: BTreeMap<&str, &str> = renames
        .iter()
        .filter(|(source, _)| !source.contains('.'))
        .map(|(source, dest)| (source.as_str(), dest.as_str()))
        .collect();
    let mut columns: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for (source, dest) in renames {
        let (table, field) = source.split_once('.').unwrap_or((source.as_str(), ""));
        let target = tables.get(table).copied().unwrap_or(table);
        let (Some(old_table), Some(new_table)) = (before.get(table), after.get(target)) else {
            return Err(Error::Plan(format!("unknown rename {source}, check the old and new table names")));
        };
        if field.is_empty() {
            if before.contains_key(dest.as_str()) || after.contains_key(table) {
                return Err(Error::Plan(format!("invalid rename {source}, choose a removed and an added table")));
            }
            continue;
        }
        let valid = !old_table.columns.contains_key(dest.as_str())
            && old_table.columns.contains_key(field)
            && new_table.columns.contains_key(dest.as_str())
            && !new_table.columns.contains_key(field);
        if !valid {
            return Err(Error::Plan(format!("invalid rename {source}, choose a removed and an added column")));
        }
        columns.entry(table).or_default().insert(field, dest.as_str());
    }

    let mut result = Snapshot::new();
    let mut steps = Vec::new();
    for (table, spec) in before {
        let target = tables.get(table.as_str()).copied().unwrap_or(table.as_str());
        if result.contains_key(target) {
            return Err(Error::Plan(format!("duplicate rename to {target}, choose distinct tables")));
        }
        if !names::valid(target) {
            return Err(Error::Plan(format!("invalid table name {target}, use a plain identifier")));
        }
        if table != target {
            let sql = format!("ALTER TABLE {} RENAME TO {}", ddl::table_ref(d, table), d.quote(target));
            let breaks = Breaks::RenameTable { old: table.clone(), new: target.to_owned() };
            steps.push(Step::new(sql, Risk::Review, "rename table and preserve rows").breaking(breaks));
        }
        let fields = columns.get(table.as_str()).cloned().unwrap_or_default();
        let mut seen = BTreeSet::new();
        if fields.values().any(|new| !seen.insert(*new)) {
            return Err(Error::Plan(format!("duplicate rename in {table}, choose distinct columns")));
        }
        for (old, new) in &fields {
            let sql = format!(
                "ALTER TABLE {} RENAME COLUMN {} TO {}",
                ddl::table_ref(d, target),
                d.quote(old),
                d.quote(new)
            );
            let breaks = Breaks::RenameColumn {
                table: target.to_owned(),
                old: (*old).to_owned(),
                new: (*new).to_owned(),
            };
            steps.push(Step::new(sql, Risk::Review, "rename column and preserve values").breaking(breaks));
        }
        let mut next = spec.clone();
        next.columns = spec
            .columns
            .iter()
            .map(|(name, text)| {
                let renamed = fields.get(name.as_str()).map_or_else(|| name.clone(), |new| (*new).to_owned());
                (renamed, text.clone())
            })
            .collect();
        result.insert(target.to_owned(), next);
    }
    Ok((result, steps))
}
