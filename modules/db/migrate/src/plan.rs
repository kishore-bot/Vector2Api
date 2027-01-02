//! Two snapshots in, ordered steps out. The order is 1.0.0's: renames, drops of
//! foreign keys, rules, indexes and tables, then alters, creates, rules, indexes
//! and foreign keys. A foreign key is always dropped and added again when a key
//! or a column type changes, because it may depend on them.
//!
//! A step is `Safe` only when PostgreSQL does it without reading or rewriting a
//! table that is in use, and without a lock that stops reads or writes for long.

use std::collections::{BTreeMap, BTreeSet};

use v2_sql::Dialect;

use crate::ddl;
use crate::error::Error;
use crate::names;
use crate::plan_column::{ColumnSpec, alter, constant};
use crate::plan_rename::{moved, rename_steps};
use crate::snapshot::{Snapshot, Table, differs, same_text};
use crate::sorted_step;
use crate::step::{Breaks, Loss, OwnIndex, Risk, Step};

/// # Errors
/// A change cannot be planned safely, or a name is not a plain identifier.
/// The text names the table.
pub fn plan(
    d: &dyn Dialect,
    before: &Snapshot,
    after: &Snapshot,
    renames: &BTreeMap<String, String>,
) -> Result<Vec<Step>, Error> {
    let (old, moves) = moved(before, after, renames)?;
    let renamed = rename_steps(&moves, |table| ddl::table_ref(d, table), |name| d.quote(name));
    let rebuild = needs_rebuild(d, &old, after)?;
    let empty = Table::default();
    let tables: BTreeSet<&str> = old.keys().chain(after.keys()).map(String::as_str).collect();
    let mut planner = Planner { d, rebuild, out: Buckets::default() };
    for name in tables {
        let previous = old.get(name).unwrap_or(&empty);
        let target = after.get(name).unwrap_or(&empty);
        planner.table(name, previous, target, old.contains_key(name), after.contains_key(name))?;
    }
    Ok(planner.out.order(renamed))
}

/// True when a key is dropped or a column changes its type. Then every foreign key is rebuilt.
fn needs_rebuild(d: &dyn Dialect, old: &Snapshot, after: &Snapshot) -> Result<bool, Error> {
    for (name, table) in old {
        let target = after.get(name);
        for (rule, text) in &table.rules {
            if !(text.starts_with("PRIMARY KEY") || text.starts_with("UNIQUE")) {
                continue;
            }
            let kept = target.and_then(|t| t.rules.get(rule));
            if !matches!(kept, Some(now) if same_text(now, text)) {
                return Ok(true);
            }
        }
        let Some(target) = target else { continue };
        for (column, text) in &table.columns {
            let Some(now) = target.columns.get(column) else { continue };
            let was = ColumnSpec::parse(d, name, column, text)?;
            let is = ColumnSpec::parse(d, name, column, now)?;
            if was.kind != is.kind {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The steps of one kind, kept apart so that they come out in 1.0.0's order.
#[derive(Default)]
struct Buckets {
    drop_refs: Vec<Step>,
    drop_rules: Vec<Step>,
    drop_indexes: Vec<Step>,
    drop_tables: Vec<Step>,
    alter: Vec<Step>,
    create: Vec<Step>,
    rules: Vec<Step>,
    indexes: Vec<Step>,
    refs: Vec<Step>,
}

impl Buckets {
    fn order(self, renames: Vec<Step>) -> Vec<Step> {
        [
            renames,
            self.drop_refs,
            self.drop_rules,
            self.drop_indexes,
            self.drop_tables,
            self.alter,
            self.create,
            self.rules,
            self.indexes,
            self.refs,
        ]
        .concat()
    }
}

struct Planner<'a> {
    d: &'a dyn Dialect,
    rebuild: bool,
    out: Buckets,
}

impl Planner<'_> {
    fn table(
        &mut self,
        name: &str,
        previous: &Table,
        target: &Table,
        existed: bool,
        kept: bool,
    ) -> Result<(), Error> {
        check(name)?;
        let table = ddl::table_ref(self.d, name);
        for (rule, text) in &previous.rules {
            let foreign = text.starts_with("FOREIGN KEY");
            let changed = differs(Some(text), target.rules.get(rule));
            if !(changed || (foreign && self.rebuild)) || !(foreign || kept) {
                continue;
            }
            let sql = format!("ALTER TABLE {table} DROP CONSTRAINT {}", self.d.quote(rule));
            let step = Step::new(sql, Risk::Review, "remove constraint");
            if foreign {
                self.out.drop_refs.push(step);
            } else {
                self.out.drop_rules.push(step);
            }
        }
        if !kept {
            let sql = format!("DROP TABLE {table}");
            let step = Step::new(sql, Risk::Destructive, "deletes all rows, confirm or rename");
            let step = step.breaking(Breaks::DropTable(name.to_owned()));
            self.out.drop_tables.push(step.lossy(Loss::Table(name.to_owned())));
            return Ok(());
        }
        for (index, text) in &previous.indexes {
            if differs(Some(text), target.indexes.get(index)) {
                let sql = format!("DROP INDEX public.{}", self.d.quote(index));
                self.out.drop_indexes.push(Step::new(sql, Risk::Review, "remove index"));
            }
        }
        for (column, text) in &target.columns {
            if differs(previous.columns.get(column), Some(text)) {
                ColumnSpec::parse(self.d, name, column, text)?;
            }
        }
        if existed {
            self.columns(name, &table, previous, target)?;
        } else {
            let body = target
                .columns
                .iter()
                .map(|(column, text)| format!("{} {text}", self.d.quote(column)))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!("CREATE TABLE {table} ({body})");
            self.out.create.push(Step::new(sql, Risk::Safe, "create table"));
        }
        self.constraints(name, &table, previous, target, existed)
    }

    fn columns(&mut self, name: &str, table: &str, previous: &Table, target: &Table) -> Result<(), Error> {
        for column in previous.columns.keys() {
            if !target.columns.contains_key(column) {
                let sql = format!("ALTER TABLE {table} DROP COLUMN {}", self.d.quote(column));
                let step = Step::new(sql, Risk::Destructive, "deletes stored values, confirm or rename");
                let loss = Loss::Column { table: name.to_owned(), column: column.clone() };
                let breaks = Breaks::DropColumn { table: name.to_owned(), column: column.clone() };
                self.out.alter.push(step.breaking(breaks).lossy(loss));
            }
        }
        for (column, text) in &target.columns {
            match previous.columns.get(column) {
                None => {
                    let spec = ColumnSpec::parse(self.d, name, column, text)?;
                    let sql = format!("ALTER TABLE {table} ADD COLUMN {} {text}", self.d.quote(column));
                    let step = added(sql, name, column, &spec);
                    let has = |base: &str| target.columns.contains_key(base);
                    self.out.alter.push(sorted_step::added(step, name, column, has));
                }
                Some(old) if !same_text(old, text) => {
                    let old = ColumnSpec::parse(self.d, name, column, old)?;
                    let new = ColumnSpec::parse(self.d, name, column, text)?;
                    self.out.alter.extend(alter(self.d, table, column, &old, &new)?);
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    fn constraints(
        &mut self,
        name: &str,
        table: &str,
        previous: &Table,
        target: &Table,
        existed: bool,
    ) -> Result<(), Error> {
        let risk = if existed { Risk::Review } else { Risk::Safe };
        for (rule, text) in &target.rules {
            let foreign = text.starts_with("FOREIGN KEY");
            if !(differs(previous.rules.get(rule), Some(text)) || (foreign && self.rebuild)) {
                continue;
            }
            check(rule)?;
            let allowed = ["FOREIGN KEY (", "CHECK (", "UNIQUE (", "PRIMARY KEY ("];
            if !allowed.iter().any(|prefix| text.starts_with(prefix)) {
                return Err(Error::Plan(format!(
                    "{table}: unsupported constraint {rule}, use a model constraint"
                )));
            }
            let sql = format!("ALTER TABLE {table} ADD CONSTRAINT {} {text}", self.d.quote(rule));
            let reason = if existed {
                "add constraint, reads every row while writes wait"
            } else {
                "add constraint"
            };
            let step = Step::new(sql, risk, reason);
            if foreign {
                self.out.refs.push(step);
            } else {
                self.out.rules.push(step);
            }
        }
        for (index, text) in &target.indexes {
            if !differs(previous.indexes.get(index), Some(text)) {
                continue;
            }
            check(index)?;
            if !ddl::is_index_text(text) {
                return Err(Error::Plan(format!("{name}: unsupported index {index}, use a model index")));
            }
            let quoted = self.d.quote(index);
            self.out.indexes.push(if existed {
                // Built beside the traffic, so reads and writes go on.
                let sql = format!("CREATE INDEX CONCURRENTLY {quoted} ON {table}{text}");
                let own = OwnIndex { table: name.to_owned(), name: index.clone() };
                Step::new(sql, Risk::Safe, "build index without stopping writes, on its own").alone(own)
            } else {
                Step::new(format!("CREATE INDEX {quoted} ON {table}{text}"), Risk::Safe, "build index")
            });
        }
        Ok(())
    }
}

/// The step that adds a column to a table that exists, with its risk. A nullable
/// column, or one with a constant default, changes only the catalog (PostgreSQL 11).
fn added(sql: String, table: &str, column: &str, spec: &ColumnSpec) -> Step {
    if spec.identity {
        return Step::new(sql, Risk::Review, "numbers every row: rewrites the table while reads and writes wait");
    }
    match &spec.default {
        Some(value) if !constant(value) => Step::new(
            sql,
            Risk::Review,
            "the default is computed for each row: rewrites the table while reads and writes wait",
        ),
        Some(_) => Step::new(sql, Risk::Safe, "add column with a default"),
        None if spec.not_null => {
            let breaks = Breaks::Required { table: table.to_owned(), column: column.to_owned() };
            Step::new(sql, Risk::Review, "fails when the table has rows: a required column needs a default")
                .breaking(breaks)
        }
        None => Step::new(sql, Risk::Safe, "add nullable column"),
    }
}

fn check(name: &str) -> Result<(), Error> {
    if names::valid(name) {
        Ok(())
    } else {
        Err(Error::Plan(format!("invalid name {name}, use a plain identifier of at most 63 characters")))
    }
}
