//! The steps of MySQL and MariaDB. A change that the server can make beside the
//! traffic says `ALGORITHM=INPLACE, LOCK=NONE`, so the server refuses it rather
//! than block; a change that needs a copy or a lock is never safe. What can be
//! done online: <https://dev.mysql.com/doc/refman/8.0/en/innodb-online-ddl-operations.html>,
//! <https://mariadb.com/docs/server/server-usage/storage-engines/innodb/innodb-online-ddl/innodb-online-ddl-operations-with-the-inplace-alter-algorithm>.

use std::collections::{BTreeMap, BTreeSet};

use v2_sql::{Dialect, MySql};

use crate::sorted_step;
use crate::error::Error;
use crate::names;
use crate::plan_rename::{follow, moved, rename_steps};
use crate::snapshot::{Snapshot, Table, differs, same_text};
use crate::step::{Breaks, Loss, Risk, Step};

/// After a clause of `ALTER TABLE`.
const ONLINE: &str = ", ALGORITHM=INPLACE, LOCK=NONE";
/// After `CREATE INDEX` and `DROP INDEX`, which take no comma.
const ONLINE_INDEX: &str = " ALGORITHM=INPLACE LOCK=NONE";
const OPTIONS: &str = " ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin";

/// The steps in the order that MySQL can take them: a new index or rule is there
/// before the old one goes, because a link needs one at every moment.
#[derive(Default)]
struct Buckets {
    unlink: Vec<Step>,
    replaced: Vec<Step>,
    tables_gone: Vec<Step>,
    columns: Vec<Step>,
    create: Vec<Step>,
    added: Vec<Step>,
    removed: Vec<Step>,
    columns_gone: Vec<Step>,
    link: Vec<Step>,
}

pub(super) fn plan(
    before: &Snapshot,
    after: &Snapshot,
    renames: &BTreeMap<String, String>,
) -> Result<Vec<Step>, Error> {
    let (mut old, moves) = moved(before, after, renames)?;
    follow(&mut old, &moves, |name| MySql.quote(name));
    // A link is made again when the type of a column changes, which it may depend on.
    let retype = old.iter().any(|(name, was)| {
        let Some(now) = after.get(name) else { return false };
        was.columns.iter().any(|(column, text)| {
            now.columns.get(column).is_some_and(|new| kind(new) != kind(text))
        })
    });
    let mut out = Buckets::default();
    let all: BTreeSet<&String> = old.keys().chain(after.keys()).collect();
    for name in all {
        match (old.get(name), after.get(name)) {
            (Some(was), None) => {
                unlink(name, was, &Table::default(), false, &mut out);
                let sql = format!("DROP TABLE {}", MySql.quote(name));
                let step = Step::new(sql, Risk::Destructive, "deletes all rows, confirm or rename");
                let step = step.breaking(Breaks::DropTable(name.clone()));
                out.tables_gone.push(step.lossy(Loss::Table(name.clone())));
            }
            (None, Some(target)) => {
                check(name, target)?;
                new_table(name, target, &mut out);
            }
            (Some(was), Some(target)) => {
                check(name, target)?;
                unlink(name, was, target, retype, &mut out);
                columns(name, was, target, &mut out);
                rules(name, was, target, &mut out);
                indexes(name, was, target, &mut out);
                links(name, was, target, retype, &mut out);
            }
            (None, None) => {}
        }
    }
    let mut steps = rename_steps(&moves, |table| MySql.quote(table), |name| MySql.quote(name));
    for bucket in [
        out.unlink,
        out.replaced,
        out.tables_gone,
        out.columns,
        out.create,
        out.added,
        out.removed,
        out.columns_gone,
        out.link,
    ] {
        steps.extend(bucket);
    }
    Ok(steps)
}

fn check(name: &str, table: &Table) -> Result<(), Error> {
    let all = table.columns.keys().chain(table.indexes.keys()).chain(table.rules.keys());
    for one in all.map(String::as_str).chain([name]) {
        if !names::valid(one) {
            return Err(Error::Plan(format!("invalid name {one}, use a plain identifier of at most 63 characters")));
        }
    }
    let rule = |text: &String| {
        ["PRIMARY KEY (", "UNIQUE (", "FOREIGN KEY ("].iter().any(|start| text.starts_with(start))
    };
    let index = |text: &String| (text.starts_with('(') || text.starts_with("FULLTEXT (")) && text.ends_with(')');
    if table.rules.values().all(rule) && table.indexes.values().all(index) {
        Ok(())
    } else {
        Err(Error::Plan(format!("{name}: unsupported rule or index, use a model constraint")))
    }
}

fn kind(text: &str) -> &str {
    text.split(' ').next().unwrap_or(text)
}

fn head(text: &str) -> &str {
    text.split_once(" DEFAULT ").map_or(text, |(head, _)| head)
}

/// The type with its character set and collation: a change of these copies the table.
fn form(text: &str) -> String {
    head(text).replace(" NOT NULL", "").replace(" AUTO_INCREMENT", "")
}

fn foreign(text: &str) -> bool {
    text.starts_with("FOREIGN KEY")
}

fn alter(table: &str, clause: &str) -> String {
    format!("ALTER TABLE {} {clause}", MySql.quote(table))
}

fn unlink(name: &str, was: &Table, target: &Table, retype: bool, out: &mut Buckets) {
    for (rule, text) in was.rules.iter().filter(|(_, text)| foreign(text)) {
        if retype || differs(Some(text), target.rules.get(rule)) {
            let sql = alter(name, &format!("DROP FOREIGN KEY {}", MySql.quote(rule)));
            out.unlink.push(Step::new(sql, Risk::Review, "remove constraint"));
        }
    }
}

fn links(name: &str, was: &Table, target: &Table, retype: bool, out: &mut Buckets) {
    for (rule, text) in target.rules.iter().filter(|(_, text)| foreign(text)) {
        if retype || differs(was.rules.get(rule), Some(text)) {
            let sql = alter(name, &format!("ADD CONSTRAINT {} {text}", MySql.quote(rule)));
            let why = "add constraint, the table is copied while writes wait";
            out.link.push(Step::new(sql, Risk::Review, why));
        }
    }
}

fn new_table(name: &str, target: &Table, out: &mut Buckets) {
    let mut lines: Vec<String> =
        target.columns.iter().map(|(column, text)| format!("{} {text}", MySql.quote(column))).collect();
    for (rule, text) in target.rules.iter().filter(|(_, text)| !foreign(text)) {
        if text.starts_with("PRIMARY KEY") {
            lines.push(text.clone());
        } else {
            lines.push(format!("CONSTRAINT {} {text}", MySql.quote(rule)));
        }
    }
    for (index, text) in &target.indexes {
        match text.strip_prefix("FULLTEXT ") {
            Some(columns) => lines.push(format!("FULLTEXT INDEX {} {columns}", MySql.quote(index))),
            None => lines.push(format!("INDEX {} {text}", MySql.quote(index))),
        }
    }
    let sql = format!("CREATE TABLE {} ({}){OPTIONS}", MySql.quote(name), lines.join(", "));
    out.create.push(Step::new(sql, Risk::Safe, "create table"));
    // After every table is there, so links in a circle work.
    for (rule, text) in target.rules.iter().filter(|(_, text)| foreign(text)) {
        let sql = alter(name, &format!("ADD CONSTRAINT {} {text}", MySql.quote(rule)));
        out.link.push(Step::new(sql, Risk::Safe, "add constraint to a new table"));
    }
}

fn columns(name: &str, was: &Table, target: &Table, out: &mut Buckets) {
    // A table with a full-text index cannot be rebuilt beside the traffic.
    let searched = |table: &Table| table.indexes.values().any(|text| text.starts_with("FULLTEXT "));
    let full_text = searched(was) || searched(target);
    let online = if full_text { "" } else { ONLINE };
    let safe = if full_text { Risk::Review } else { Risk::Safe };
    for column in was.columns.keys().filter(|column| !target.columns.contains_key(*column)) {
        let sql = alter(name, &format!("DROP COLUMN {}{online}", MySql.quote(column)));
        let step = Step::new(sql, Risk::Destructive, "deletes stored values, confirm or rename");
        let breaks = Breaks::DropColumn { table: name.to_owned(), column: column.clone() };
        let loss = Loss::Column { table: name.to_owned(), column: column.clone() };
        out.columns_gone.push(step.breaking(breaks).lossy(loss));
    }
    for (column, text) in &target.columns {
        let required = head(text).contains(" NOT NULL") && !text.contains(" DEFAULT ");
        let at = || (name.to_owned(), column.clone());
        let step = match was.columns.get(column) {
            None => {
                let clause = format!("ADD COLUMN {} {text}", MySql.quote(column));
                if text.contains("AUTO_INCREMENT") || text.contains(" DEFAULT (") || text.contains("CURRENT_TIMESTAMP")
                {
                    let why = "the value is made for each row: the table is copied while writes wait";
                    Step::new(alter(name, &clause), Risk::Review, why)
                } else if required {
                    let (table, column) = at();
                    let why = "the rows that exist get the empty value of the type: give a default";
                    Step::new(alter(name, &format!("{clause}{online}")), Risk::Review, why)
                        .breaking(Breaks::Required { table, column })
                } else {
                    Step::new(alter(name, &format!("{clause}{online}")), safe, if full_text { "add column, writes wait: the table has a full-text index" } else { "add column" })
                }
            }
            Some(old) if !same_text(old, text) => {
                let clause = format!("MODIFY COLUMN {} {text}", MySql.quote(column));
                if kind(old) != kind(text) {
                    let (table, column) = at();
                    let why = "type conversion may lose data, the table is copied while writes wait";
                    Step::new(alter(name, &clause), Risk::Destructive, why)
                        .breaking(Breaks::NewType { table: table.clone(), column: column.clone() })
                        .lossy(Loss::Type { table, column })
                } else if form(old) != form(text) {
                    let why = "change the collation, the table is copied while writes wait";
                    Step::new(alter(name, &clause), Risk::Review, why)
                } else {
                    let why = "change the column, fill missing values first";
                    let mut step = Step::new(alter(name, &format!("{clause}{online}")), Risk::Review, why);
                    if required && !head(old).contains(" NOT NULL") {
                        let (table, column) = at();
                        step = step.breaking(Breaks::Required { table, column });
                    }
                    step
                }
            }
            Some(_) => continue,
        };
        // A new column only: a change of one is no fill.
        let has = |base: &str| !was.columns.contains_key(column) && target.columns.contains_key(base);
        out.columns.push(sorted_step::added(step, name, column, has));
    }
}

/// The key and the unique rules.
fn rules(name: &str, was: &Table, target: &Table, out: &mut Buckets) {
    let primary = |table: &Table| table.rules.values().find(|text| text.starts_with("PRIMARY KEY")).cloned();
    let (old_key, new_key) = (primary(was), primary(target));
    if differs(old_key.as_ref(), new_key.as_ref()) {
        // In one statement: a table with a numbered column is never without its key.
        let mut clauses = Vec::new();
        if old_key.is_some() {
            clauses.push("DROP PRIMARY KEY".to_owned());
        }
        clauses.extend(new_key.map(|key| format!("ADD {key}")));
        let why = "change the key, the table is copied while writes wait";
        out.added.push(Step::new(alter(name, &clauses.join(", ")), Risk::Review, why));
    }
    let unique = |text: &String| text.starts_with("UNIQUE");
    for (rule, text) in was.rules.iter().filter(|(_, text)| unique(text)) {
        if differs(Some(text), target.rules.get(rule)) {
            let sql = alter(name, &format!("DROP INDEX {}{ONLINE}", MySql.quote(rule)));
            let step = Step::new(sql, Risk::Review, "remove constraint");
            if target.rules.contains_key(rule) { out.replaced.push(step) } else { out.removed.push(step) }
        }
    }
    for (rule, text) in target.rules.iter().filter(|(_, text)| unique(text)) {
        if differs(was.rules.get(rule), Some(text)) {
            let sql = alter(name, &format!("ADD CONSTRAINT {} {text}{ONLINE}", MySql.quote(rule)));
            let why = "add constraint, fails when two rows have the same value";
            out.added.push(Step::new(sql, Risk::Review, why));
        }
    }
}

fn indexes(name: &str, was: &Table, target: &Table, out: &mut Buckets) {
    let table = MySql.quote(name);
    for (index, text) in &was.indexes {
        if differs(Some(text), target.indexes.get(index)) {
            let sql = format!("DROP INDEX {} ON {table}{ONLINE_INDEX}", MySql.quote(index));
            let step = Step::new(sql, Risk::Review, "remove index");
            if target.indexes.contains_key(index) { out.replaced.push(step) } else { out.removed.push(step) }
        }
    }
    for (index, text) in &target.indexes {
        if !differs(was.indexes.get(index), Some(text)) {
            continue;
        }
        let quoted = MySql.quote(index);
        out.added.push(match text.strip_prefix("FULLTEXT ") {
            // A full-text index cannot be built without a lock.
            Some(columns) => {
                let sql = format!("CREATE FULLTEXT INDEX {quoted} ON {table} {columns}");
                Step::new(sql, Risk::Review, "build a full-text index, writes wait")
            }
            None => {
                let sql = format!("CREATE INDEX {quoted} ON {table} {text}{ONLINE_INDEX}");
                Step::new(sql, Risk::Safe, "build index without stopping writes")
            }
        });
    }
}
