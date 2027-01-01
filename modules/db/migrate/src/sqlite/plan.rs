//! The steps of SQLite. ALTER renames, and adds a simple column; an index is made
//! and dropped on its own. Every other change makes the table new: create, copy,
//! drop the old one, rename.

use std::collections::{BTreeMap, BTreeSet};

use v2_sql::{Dialect, Sqlite};

use crate::sorted_step;
use crate::error::Error;
use crate::names;
use crate::plan_rename::{follow, moved, rename_steps};
use crate::snapshot::{Snapshot, Table, differs, same_text};
use crate::step::{Breaks, Loss, Risk, Step};

pub(super) fn plan(
    before: &Snapshot,
    after: &Snapshot,
    renames: &BTreeMap<String, String>,
) -> Result<Vec<Step>, Error> {
    let (mut old, moves) = moved(before, after, renames)?;
    follow(&mut old, &moves, |name| Sqlite.quote(name));
    let mut steps = rename_steps(&moves, |table| Sqlite.quote(table), |name| Sqlite.quote(name));
    let (mut dropped_indexes, mut dropped_tables, mut changes) = (Vec::new(), Vec::new(), Vec::new());
    let all: BTreeSet<&String> = old.keys().chain(after.keys()).collect();
    for name in all {
        match (old.get(name), after.get(name)) {
            (Some(_), None) => {
                let sql = format!("DROP TABLE {}", Sqlite.quote(name));
                let step = Step::new(sql, Risk::Destructive, "deletes all rows, confirm or rename");
                let step = step.breaking(Breaks::DropTable(name.clone()));
                dropped_tables.push(step.lossy(Loss::Table(name.clone())));
            }
            (None, Some(target)) => {
                check(name, target)?;
                changes.push(Step::new(create(name, target), Risk::Safe, "create table"));
                for (index, text) in &target.indexes {
                    changes.push(Step::new(create_index(name, index, text), Risk::Safe, "build index"));
                }
            }
            (Some(was), Some(target)) => {
                check(name, target)?;
                if needs_new(was, target) {
                    changes.extend(rebuild(name, was, target));
                } else {
                    in_place(name, was, target, &mut dropped_indexes, &mut changes);
                }
            }
            (None, None) => {}
        }
    }
    steps.extend(dropped_indexes);
    steps.extend(dropped_tables);
    steps.extend(changes);
    Ok(steps)
}

/// Names and texts go into statements, so they are checked, also those of a file.
/// A step is prepared as one statement, so a text cannot add a second one.
fn check(name: &str, table: &Table) -> Result<(), Error> {
    let columns = table.columns.keys();
    let all = columns.chain(table.indexes.keys()).map(String::as_str).chain([name]);
    for one in all {
        if !names::valid(one) {
            return Err(Error::Plan(format!("invalid name {one}, use a plain identifier of at most 63 characters")));
        }
    }
    let rule = |text: &String| {
        ["PRIMARY KEY (", "UNIQUE (", "FOREIGN KEY ("].iter().any(|start| text.starts_with(start))
    };
    let index = |text: &String| (text.starts_with('(') || text.starts_with("UNIQUE (")) && text.ends_with(')');
    let column = |text: &String| ["INTEGER", "REAL", "TEXT", "BLOB"].iter().any(|kind| text.starts_with(kind));
    let ok = table.rules.values().all(rule)
        && table.indexes.values().all(index)
        && table.columns.values().all(column);
    if ok {
        Ok(())
    } else {
        Err(Error::Plan(format!("{name}: unsupported column, rule or index, use a model field")))
    }
}

/// The part of a column text before its default: the type and the null rule.
fn head(text: &str) -> &str {
    text.split_once(" DEFAULT ").map_or(text, |(head, _)| head)
}

fn kind(text: &str) -> &str {
    text.split(' ').next().unwrap_or(text)
}

/// A column that must get a value and has none to give.
fn required(text: &str) -> bool {
    head(text).ends_with(" NOT NULL") && !text.contains(" DEFAULT ")
}

/// What `ALTER TABLE ... ADD COLUMN` takes: no key, no expression as default,
/// and a value for the rows that exist when the column must have one.
fn addable(text: &str) -> bool {
    !text.contains("PRIMARY KEY") && !text.contains(" DEFAULT (") && !required(text)
}

fn rule_set(table: &Table) -> BTreeSet<String> {
    table.rules.values().map(|text| text.replace('"', "")).collect()
}

fn needs_new(was: &Table, target: &Table) -> bool {
    let changed = |(column, text): (&String, &String)| match target.columns.get(column) {
        Some(now) => !same_text(text, now),
        None => true,
    };
    let added = |(column, text): (&String, &String)| !was.columns.contains_key(column) && !addable(text);
    was.columns.iter().any(changed) || target.columns.iter().any(added) || rule_set(was) != rule_set(target)
}

fn in_place(name: &str, was: &Table, target: &Table, dropped: &mut Vec<Step>, changes: &mut Vec<Step>) {
    for (index, text) in &was.indexes {
        if differs(Some(text), target.indexes.get(index)) {
            let sql = format!("DROP INDEX {}", Sqlite.quote(index));
            dropped.push(Step::new(sql, Risk::Review, "remove index"));
        }
    }
    for (column, text) in &target.columns {
        if !was.columns.contains_key(column) {
            let sql = format!("ALTER TABLE {} ADD COLUMN {} {text}", Sqlite.quote(name), Sqlite.quote(column));
            let step = Step::new(sql, Risk::Safe, "add column");
            let has = |base: &str| target.columns.contains_key(base);
            changes.push(sorted_step::added(step, name, column, has));
        }
    }
    for (index, text) in &target.indexes {
        if differs(was.indexes.get(index), Some(text)) {
            let step = Step::new(create_index(name, index, text), Risk::Review, "build index, writes wait");
            changes.push(step);
        }
    }
}

/// `CREATE TABLE` of `table` under the name `under`.
fn create(under: &str, table: &Table) -> String {
    let mut lines: Vec<String> =
        table.columns.iter().map(|(column, text)| format!("{} {text}", Sqlite.quote(column))).collect();
    for (rule, text) in &table.rules {
        if text.starts_with("PRIMARY KEY") {
            lines.push(text.clone());
        } else {
            lines.push(format!("CONSTRAINT {} {text}", Sqlite.quote(rule)));
        }
    }
    format!("CREATE TABLE {} ({})", Sqlite.quote(under), lines.join(", "))
}

fn create_index(table: &str, index: &str, text: &str) -> String {
    let (unique, columns) = match text.strip_prefix("UNIQUE ") {
        Some(rest) => ("UNIQUE ", rest),
        None => ("", text),
    };
    format!("CREATE {unique}INDEX {} ON {} {columns}", Sqlite.quote(index), Sqlite.quote(table))
}

/// What the copy loses or needs, for the reviewer.
fn copy_risk(name: &str, was: &Table, target: &Table) -> (Risk, String, Option<Breaks>) {
    let mut reason = String::from("copies every row into the new table while writes wait");
    let mut risk = Risk::Review;
    let mut breaks = None;
    let gone: Vec<&str> =
        was.columns.keys().filter(|column| !target.columns.contains_key(*column)).map(String::as_str).collect();
    if let Some(first) = gone.first() {
        risk = Risk::Destructive;
        reason.push_str(&format!(", deletes the stored values of {}", gone.join(", ")));
        breaks = Some(Breaks::DropColumn { table: name.to_owned(), column: (*first).to_owned() });
    }
    for (column, text) in &target.columns {
        let old = was.columns.get(column);
        let at = || (name.to_owned(), column.clone());
        if old.is_some_and(|old| kind(old) != kind(text)) {
            risk = Risk::Destructive;
            reason.push_str(&format!(", converts the values of {column}"));
            let (table, column) = at();
            breaks.get_or_insert(Breaks::NewType { table, column });
        }
        // A value that is empty is copied as it is: the default does not count for it.
        let fails = match old {
            Some(old) => {
                let empty = !head(old).ends_with(" NOT NULL") && !old.contains("PRIMARY KEY");
                empty && head(text).ends_with(" NOT NULL")
            }
            None => required(text),
        };
        if fails {
            reason.push_str(&format!(", fails when {column} has no value in a row"));
            let (table, column) = at();
            breaks.get_or_insert(Breaks::Required { table, column });
        }
    }
    (risk, reason, breaks)
}

fn rebuild(name: &str, was: &Table, target: &Table) -> Vec<Step> {
    let new = format!("_v2_new_{name}");
    let (quoted, new_quoted) = (Sqlite.quote(name), Sqlite.quote(&new));
    let review = |sql: String, reason: &str| Step::new(sql, Risk::Review, reason);
    let mut out = vec![review(create(&new, target), "make the table new, ALTER cannot do this change")];
    let kept: Vec<String> = target
        .columns
        .keys()
        .filter(|column| was.columns.contains_key(*column))
        .map(|column| Sqlite.quote(column))
        .collect();
    let (risk, reason, breaks) = copy_risk(name, was, target);
    if !kept.is_empty() {
        let kept = kept.join(", ");
        let sql = format!("INSERT INTO {new_quoted} ({kept}) SELECT {kept} FROM {quoted}");
        let mut step = Step::new(sql, risk, &reason);
        step.breaks = breaks.clone();
        out.push(step);
    }
    let counted = |table: &Table| table.columns.values().any(|text| text.ends_with("AUTOINCREMENT"));
    if counted(was) && counted(target) {
        // Without this, the ids of deleted rows at the end are given out again.
        let why = "keep the last number that was given out";
        let of_old = format!("FROM sqlite_sequence WHERE name = '{name}'");
        let has_new = format!("SELECT 1 FROM sqlite_sequence WHERE name = '{new}'");
        out.push(review(
            format!(
                "UPDATE sqlite_sequence SET seq = max(seq, (SELECT seq {of_old})) \
                 WHERE name = '{new}' AND EXISTS (SELECT 1 {of_old})"
            ),
            why,
        ));
        out.push(review(
            format!(
                "INSERT INTO sqlite_sequence (name, seq) SELECT '{new}', seq {of_old} AND NOT EXISTS ({has_new})"
            ),
            why,
        ));
    }
    let mut drop = review(format!("DROP TABLE {quoted}"), "remove the old table, its rows are copied");
    if kept.is_empty() {
        drop.risk = Risk::Destructive;
        drop.reason = "deletes all rows: no column of the old table keeps its name, confirm or rename".into();
        drop.breaks = breaks;
        drop = drop.lossy(Loss::Table(name.to_owned()));
    }
    drop.rebuild = Some(name.to_owned());
    out.push(drop);
    out.push(review(format!("ALTER TABLE {new_quoted} RENAME TO {quoted}"), "give the new table its name"));
    for (index, text) in &target.indexes {
        out.push(review(create_index(name, index, text), "build index, writes wait"));
    }
    out
}
