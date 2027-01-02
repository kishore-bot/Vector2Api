//! What the driver keeps of an `Op` after startup: the SQL text, and what a
//! run must check about its answer (owner rules).

use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::driver::Rows;
use v2_db::model::{Catalog, FieldId, ModelId};
use v2_db::names::constraint;
use v2_db::op::{Op, Owned, Slot};
use v2_sql::{compile_together, Compiled, Postgres, compile};

use crate::rows::PgRows;

/// How the answer of a write must be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// Nothing to check.
    Plain,
    /// One row with an owner: no row means the owner is missing.
    OneOwned,
    /// Many rows with an owner: fewer rows than the list in this slot, which has
    /// one item for each row, means an owner is missing.
    ManyOwned(Slot),
    /// An update with an owner: the first row says whether the owner is there.
    UpdateOwned,
    /// A `put`: no row means that the row there may not be changed.
    Put,
    /// A `put` with an owner: an update with an owner, then as `Put`.
    PutOwned,
    /// Fixed SQL of a module: its answer has this many columns, or is a count.
    Fixed(usize),
}

/// One `Op` ready for runs. Values are bound by the kinds of the server.
pub struct Prepared {
    pub(crate) sql: String,
    pub(crate) shape: Shape,
    /// The name of the owned field, for `Missing`.
    pub(crate) owner_field: String,
    /// A delete: a foreign key fault of it means the row still has children (InUse).
    pub(crate) delete: bool,
    /// For a `put`: the unique rule of its `on`, as the migration names it.
    rule: String,
    /// The columns of each part of a joined read; empty for one statement.
    pub(crate) widths: Vec<usize>,
    /// A write of many rows: the list that has one item for each row.
    rows: Option<Slot>,
}

impl Prepared {
    /// A write of many rows that was given none: the server has nothing to do.
    pub(crate) fn idle(&self, values: &[Datum]) -> bool {
        let list = self.rows.and_then(|slot| values.get(usize::from(slot.0)));
        matches!(list, Some(Datum::List(items)) if items.is_empty())
    }
}

/// Compiles the reads of `ops` into one statement.
///
/// # Errors
/// An op is not a plain read, or it does not fit the catalog.
pub(crate) fn prepare_together(catalog: &Catalog, ops: &[Op]) -> Result<Prepared, String> {
    let (compiled, widths) = compile_together(catalog, ops, &Postgres)?;
    Ok(Prepared {
        sql: compiled.sql,
        shape: Shape::Plain,
        owner_field: String::new(),
        delete: false,
        rule: String::new(),
        widths,
        rows: None,
    })
}

/// Compiles an op for PostgreSQL.
///
/// # Errors
/// The op does not fit the catalog; the text says what to change.
pub(crate) fn prepare(catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
    if let Op::Fixed { sql, columns, .. } = op {
        return Ok(Prepared {
            sql: sql.to_string(),
            shape: Shape::Fixed(usize::from(*columns)),
            owner_field: String::new(),
            delete: false,
            rule: String::new(),
            widths: Vec::new(),
            rows: None,
        });
    }
    let compiled: Compiled = compile(catalog, op, &Postgres)?;
    let (shape, model, owned): (Shape, ModelId, &[Owned]) = match op {
        Op::Insert { model, owned, .. } if !owned.is_empty() => (Shape::OneOwned, *model, owned),
        Op::InsertMany { model, values, owned, .. } if !owned.is_empty() => {
            let (_, rows) = values.first().ok_or("many rows need at least one field to write")?;
            (Shape::ManyOwned(*rows), *model, owned)
        }
        Op::Update { model, owned, .. } if !owned.is_empty() => (Shape::UpdateOwned, *model, owned),
        Op::UpdateMany { model, key, owned, .. } if !owned.is_empty() => (Shape::ManyOwned(*key), *model, owned),
        Op::Upsert { model, owned, .. } if !owned.is_empty() => (Shape::PutOwned, *model, owned),
        Op::Upsert { model, owned, .. } => (Shape::Put, *model, owned),
        _ => (Shape::Plain, ModelId(0), &[]),
    };
    let owner_field = owner_name(catalog, model, owned)?;
    let rule = match op {
        Op::Upsert { model, conflict, .. } => put_rule(catalog, *model, conflict)?,
        _ => String::new(),
    };
    let rows = match op {
        Op::InsertMany { values, .. } => values.first().map(|(_, slot)| *slot),
        Op::UpdateMany { key, .. } => Some(*key),
        _ => None,
    };
    Ok(Prepared {
        sql: compiled.sql,
        shape,
        owner_field,
        delete: matches!(op, Op::Delete { .. }),
        rule,
        widths: Vec::new(),
        rows,
    })
}

/// The name of the key or unique rule that has the columns of `conflict`.
fn put_rule(catalog: &Catalog, model: ModelId, conflict: &[FieldId]) -> Result<String, String> {
    let table = catalog
        .models
        .get(usize::from(model.0))
        .ok_or_else(|| format!("model {} is not in the catalog", model.0))?;
    let columns = conflict
        .iter()
        .map(|id| {
            table
                .fields
                .get(usize::from(id.0))
                .map(|f| f.name.as_ref())
                .ok_or_else(|| format!("field {} is not in {}", id.0, table.name))
        })
        .collect::<Result<Vec<&str>, String>>()?;
    let kind = if conflict == [table.key] { "pkey" } else { "key" };
    Ok(constraint(&table.table, &columns, kind))
}

fn owner_name(catalog: &Catalog, model: ModelId, owned: &[Owned]) -> Result<String, String> {
    let Some(check) = owned.first() else {
        return Ok(String::new());
    };
    let table = catalog
        .models
        .get(usize::from(model.0))
        .ok_or_else(|| format!("model {} is not in the catalog", model.0))?;
    table
        .fields
        .get(usize::from(check.field.0))
        .map(|f| f.name.to_string())
        .ok_or_else(|| format!("field {} is not in {}", check.field.0, table.name))
}

/// The answer of one run, read by the shape of its op.
///
/// # Errors
/// An owner is missing, or the answer does not have the form the op promises.
pub(crate) fn settle(prepared: &Prepared, values: &[Datum], rows: PgRows) -> Result<PgRows, Fault> {
    match prepared.shape {
        Shape::Plain => Ok(rows),
        Shape::Fixed(columns) => {
            if columns > 0 && !rows.is_empty() && rows.width() != columns {
                return Err(Fault::Broken(format!(
                    "the fixed SQL gives {} columns and its module names {columns} kinds",
                    rows.width()
                )));
            }
            Ok(rows)
        }
        Shape::OneOwned => {
            if rows.count() == 0 {
                return Err(missing(prepared));
            }
            Ok(rows)
        }
        Shape::ManyOwned(slot) => {
            let Some(Datum::List(items)) = values.get(usize::from(slot.0)) else {
                return Err(Fault::Broken("the rows of a write of many rows are not a list".into()));
            };
            if rows.count() < items.len() as u64 {
                return Err(missing(prepared));
            }
            Ok(rows)
        }
        Shape::UpdateOwned => {
            // Columns: owner check, changed mark, then the fields that come back.
            if rows.is_empty() || !rows.owner_ok(0)? {
                return Err(missing(prepared));
            }
            Ok(rows.keep_changed(1))
        }
        Shape::Put => {
            if rows.is_empty() {
                return Err(taken(prepared));
            }
            Ok(rows)
        }
        Shape::PutOwned => {
            if rows.is_empty() || !rows.owner_ok(0)? {
                return Err(missing(prepared));
            }
            let rows = rows.keep_changed(1);
            if rows.is_empty() {
                return Err(taken(prepared));
            }
            Ok(rows)
        }
    }
}

/// The row with these values is there, but the tenant or deleted rule hides it.
fn taken(prepared: &Prepared) -> Fault {
    Fault::Taken {
        rule: prepared.rule.clone(),
    }
}

/// The fault as the operation means it. A foreign key fault of a delete says
/// that other rows still point to the row, which is InUse; for every other write
/// it says that the value points to a row that is not there, which is Missing.
pub(crate) fn fault_for(prepared: &Prepared, fault: Fault) -> Fault {
    match fault {
        Fault::Missing { field } if prepared.delete => Fault::InUse { rule: field },
        other => other,
    }
}

fn missing(prepared: &Prepared) -> Fault {
    Fault::Missing {
        field: prepared.owner_field.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_sql_keeps_its_text_and_its_columns() {
        let text = "SELECT id FROM v2_t WHERE tenant = $1";
        let op = Op::Fixed { sql: text.into(), params: Vec::new(), columns: 2, writes: false };
        let found = prepare(&Catalog::default(), &op).expect("prepares");
        assert_eq!(found.sql, text);
        assert!(matches!(found.shape, Shape::Fixed(2)));
    }

    fn prepared(delete: bool) -> Prepared {
        Prepared {
            sql: String::new(),
            shape: Shape::Plain,
            owner_field: String::new(),
            delete,
            rule: String::new(),
            widths: Vec::new(),
            rows: None,
        }
    }

    #[test]
    fn a_write_of_many_rows_is_idle_only_without_rows() {
        let many = Prepared { rows: Some(Slot(1)), ..prepared(false) };
        let list = |items: Vec<Datum>| [Datum::Int(1), Datum::List(items.into())];
        assert!(many.idle(&list(Vec::new())));
        assert!(!many.idle(&list(vec![Datum::Int(7)])));
        // Not a list, or not such a write: the server answers.
        assert!(!many.idle(&[Datum::Int(1), Datum::Null]));
        assert!(!prepared(false).idle(&list(Vec::new())));
    }

    #[test]
    fn a_foreign_key_fault_of_a_delete_is_in_use() {
        let fault = Fault::Missing { field: "tasks_owner_fkey".into() };
        assert_eq!(
            fault_for(&prepared(true), fault),
            Fault::InUse { rule: "tasks_owner_fkey".into() }
        );
    }

    #[test]
    fn a_foreign_key_fault_of_another_write_stays_missing() {
        let fault = Fault::Missing { field: "tasks_owner_fkey".into() };
        assert_eq!(
            fault_for(&prepared(false), fault.clone()),
            fault
        );
    }
}
