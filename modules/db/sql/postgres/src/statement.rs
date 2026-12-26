//! What the driver keeps of an `Op` after startup: the SQL text, and what a
//! run must check about its answer (owner rules).

use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::driver::Rows;
use v2_db::model::{Catalog, ModelId};
use v2_db::op::{Op, Owned};
use v2_sql::{Compiled, Postgres, compile};

use crate::rows::PgRows;

/// How the answer of a write must be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// Nothing to check.
    Plain,
    /// One row with an owner: no row means the owner is missing.
    OneOwned,
    /// Many rows with an owner: fewer rows than values means an owner is missing.
    ManyOwned,
    /// An update with an owner: the first row says whether the owner is there.
    UpdateOwned,
}

/// One `Op` ready for runs. Values are bound by the kinds of the server.
pub struct Prepared {
    pub(crate) sql: String,
    pub(crate) shape: Shape,
    /// The name of the owned field, for `Missing`.
    pub(crate) owner_field: String,
    /// A delete: a foreign key fault of it means the row still has children (InUse).
    pub(crate) delete: bool,
}

/// Compiles an op for PostgreSQL.
///
/// # Errors
/// The op does not fit the catalog; the text says what to change.
pub(crate) fn prepare(catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
    let compiled: Compiled = compile(catalog, op, &Postgres)?;
    let (shape, model, owned): (Shape, ModelId, &[Owned]) = match op {
        Op::Insert { model, owned, .. } if !owned.is_empty() => (Shape::OneOwned, *model, owned),
        Op::InsertMany { model, owned, .. } if !owned.is_empty() => (Shape::ManyOwned, *model, owned),
        Op::Update { model, owned, .. } if !owned.is_empty() => (Shape::UpdateOwned, *model, owned),
        Op::UpdateMany { model, owned, .. } if !owned.is_empty() => (Shape::ManyOwned, *model, owned),
        _ => (Shape::Plain, ModelId(0), &[]),
    };
    let owner_field = owner_name(catalog, model, owned)?;
    Ok(Prepared {
        sql: compiled.sql,
        shape,
        owner_field,
        delete: matches!(op, Op::Delete { .. }),
    })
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
        Shape::OneOwned => {
            if rows.count() == 0 {
                return Err(missing(prepared));
            }
            Ok(rows)
        }
        Shape::ManyOwned => {
            let expected = values
                .iter()
                .find_map(|value| match value {
                    Datum::List(items) => Some(items.len()),
                    _ => None,
                })
                .unwrap_or(0);
            if rows.count() < expected as u64 {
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

    fn prepared(delete: bool) -> Prepared {
        Prepared {
            sql: String::new(),
            shape: Shape::Plain,
            owner_field: String::new(),
            delete,
        }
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
