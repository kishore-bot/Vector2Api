//! Renames that the developer names: `old=new` for a table, `table.old=new` for a
//! column. Only what is named changes; names are never guessed from similarity.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::Error;
use crate::names;
use crate::snapshot::Snapshot;
use crate::step::{Breaks, Risk, Step};

/// One rename that was asked for, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move {
    Table { old: String, new: String },
    /// `table` is the name after the table renames.
    Column { table: String, old: String, new: String },
}

/// The statements of the renames. Only the names of the database differ.
pub fn rename_steps(moves: &[Move], table_ref: impl Fn(&str) -> String, quote: impl Fn(&str) -> String) -> Vec<Step> {
    moves
        .iter()
        .map(|one| match one {
            Move::Table { old, new } => {
                let sql = format!("ALTER TABLE {} RENAME TO {}", table_ref(old), quote(new));
                let breaks = Breaks::RenameTable { old: old.clone(), new: new.clone() };
                Step::new(sql, Risk::Review, "rename table and preserve rows").breaking(breaks)
            }
            Move::Column { table, old, new } => {
                let sql = format!("ALTER TABLE {} RENAME COLUMN {} TO {}", table_ref(table), quote(old), quote(new));
                let breaks = Breaks::RenameColumn { table: table.clone(), old: old.clone(), new: new.clone() };
                Step::new(sql, Risk::Review, "rename column and preserve values").breaking(breaks)
            }
        })
        .collect()
}

/// SQLite and MySQL change the rules and indexes of a renamed column or table with
/// it, so the texts of the old schema are changed the same way before they are compared.
pub fn follow(old: &mut Snapshot, moves: &[Move], quote: impl Fn(&str) -> String) {
    for one in moves {
        match one {
            Move::Table { old: from, new } => {
                let was = format!("REFERENCES {} (", quote(from));
                let is = format!("REFERENCES {} (", quote(new));
                for text in old.values_mut().flat_map(|table| table.rules.values_mut()) {
                    *text = text.replace(&was, &is);
                }
            }
            Move::Column { table, old: from, new } => {
                let (was, is) = (quote(from), quote(new));
                if let Some(spec) = old.get_mut(table) {
                    for text in spec.rules.values_mut().chain(spec.indexes.values_mut()) {
                        // The columns after REFERENCES are of the other table.
                        match text.split_once(" REFERENCES ") {
                            Some((own, other)) => *text = format!("{} REFERENCES {other}", own.replace(&was, &is)),
                            None => *text = text.replace(&was, &is),
                        }
                    }
                }
                let start = format!("REFERENCES {} (", quote(table));
                for text in old.values_mut().flat_map(|spec| spec.rules.values_mut()) {
                    let Some((own, other)) = text.split_once(&start) else { continue };
                    *text = format!("{own}{start}{}", other.replace(&was, &is));
                }
            }
        }
    }
}

/// The renames that a database does not have yet, for a revision that stopped half
/// way. A column of a table that was renamed already is named by the new table.
#[must_use]
pub fn remaining(live: &Snapshot, renames: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let now = |table: &str| renames.get(table).map_or(table, String::as_str).to_owned();
    let mut out = BTreeMap::new();
    for (source, dest) in renames {
        match source.split_once('.') {
            None => {
                if live.contains_key(source) {
                    out.insert(source.clone(), dest.clone());
                }
            }
            Some((table, field)) => {
                // Before the table rename the column is still under the old table name.
                let at = if live.contains_key(table) { table.to_owned() } else { now(table) };
                if live.get(&at).is_some_and(|spec| spec.columns.contains_key(field)) {
                    out.insert(format!("{at}.{field}"), dest.clone());
                }
            }
        }
    }
    out
}

/// The snapshot as it is after the renames, and the renames (in order).
pub fn moved(
    before: &Snapshot,
    after: &Snapshot,
    renames: &BTreeMap<String, String>,
) -> Result<(Snapshot, Vec<Move>), Error> {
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
    let mut moves = Vec::new();
    for (table, spec) in before {
        let target = tables.get(table.as_str()).copied().unwrap_or(table.as_str());
        if result.contains_key(target) {
            return Err(Error::Plan(format!("duplicate rename to {target}, choose distinct tables")));
        }
        if !names::valid(target) {
            return Err(Error::Plan(format!("invalid table name {target}, use a plain identifier")));
        }
        if table != target {
            moves.push(Move::Table { old: table.clone(), new: target.to_owned() });
        }
        let fields = columns.get(table.as_str()).cloned().unwrap_or_default();
        let mut seen = BTreeSet::new();
        if fields.values().any(|new| !seen.insert(*new)) {
            return Err(Error::Plan(format!("duplicate rename in {table}, choose distinct columns")));
        }
        for (old, new) in &fields {
            moves.push(Move::Column { table: target.to_owned(), old: (*old).to_owned(), new: (*new).to_owned() });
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
    Ok((result, moves))
}
