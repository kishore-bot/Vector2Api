//! One `Op` made ready for runs at startup: its statements from the script of the
//! SQL core, the kinds of their result columns, and the names a fault needs.
//! Nothing here touches a connection.

use std::sync::Arc;

use v2_db::model::{Catalog, Kind, Model, ModelId};
use v2_db::names::constraint;
use v2_db::op::Op;
use v2_sql::{Arg, Column, MySql, Repeat, Role, Script, Statement, script};

/// The statements of one `Op`, in the order they run.
pub struct Prepared {
    pub(crate) steps: Vec<Step>,
    /// The column of the last read that holds the key, for the order of the rows.
    pub(crate) sort_by_key: Option<u16>,
    /// True when a step reads the keys that an earlier one gave.
    pub(crate) keys_used: bool,
    /// The rule of the primary key, as the core names it. MySQL calls it PRIMARY.
    primary: String,
}

/// One statement of the script, with what a run needs.
pub struct Step {
    pub(crate) sql: String,
    pub(crate) args: Vec<Arg>,
    pub(crate) role: Role,
    pub(crate) repeat: Repeat,
    /// The kind of each result column, in its order. Of a key read: the kind of
    /// the key, or nothing when no later step uses the keys.
    pub(crate) kinds: Arc<[Kind]>,
    /// For an owner check: the name of the field that must point to a row.
    pub(crate) owner: String,
}

impl Prepared {
    /// A fault with the names of the core: MySQL's PRIMARY is the primary key rule.
    pub(crate) fn named(&self, fault: v2_db::driver::Fault) -> v2_db::driver::Fault {
        match fault {
            v2_db::driver::Fault::Taken { rule } if rule == "PRIMARY" => {
                v2_db::driver::Fault::Taken { rule: self.primary.clone() }
            }
            other => other,
        }
    }
}

/// Makes the statements of an `Op` for MySQL.
///
/// # Errors
/// The op does not fit the catalog or cannot be written for MySQL. The text says why.
pub fn prepare(catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
    let script: Script = script(catalog, op, &MySql)?;
    let model = model_of(op).and_then(|id| catalog.models.get(usize::from(id.0)));
    let key_kinds: Vec<Option<Kind>> = (0..script.steps.len()).map(|at| used_kind(&script.steps, at)).collect();
    let keys_used = script.steps.iter().any(|s| s.args.iter().any(|a| matches!(a, Arg::Keys(_))));
    let steps = script
        .steps
        .into_iter()
        .zip(key_kinds)
        .map(|(statement, key_kind)| {
            // For the lock of an owner the writer names a field of the owner model,
            // not of this one: the step that uses the keys knows their kind.
            let kinds = if statement.role == Role::Keys {
                key_kind.into_iter().collect()
            } else {
                kinds_of(&statement.columns, model)?
            };
            let owner = match statement.role {
                Role::Owner { field } => model
                    .and_then(|m| m.fields.get(usize::from(field.0)))
                    .map(|f| f.name.to_string())
                    .ok_or_else(|| "an owner check names a field that is not in the model".to_owned())?,
                _ => String::new(),
            };
            Ok(Step {
                sql: statement.sql,
                args: statement.args,
                role: statement.role,
                repeat: statement.repeat,
                kinds,
                owner,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(Prepared {
        steps,
        sort_by_key: script.sort_by_key,
        keys_used,
        primary: primary_rule(model),
    })
}

/// The kind of the keys that the step at `at` reads, told by the step that uses
/// them: the next one with `Arg::Keys` before other keys take their place.
fn used_kind(steps: &[Statement], at: usize) -> Option<Kind> {
    steps
        .iter()
        .skip(at + 1)
        .take_while(|s| !matches!(s.role, Role::Keys | Role::Insert { .. }))
        .flat_map(|s| &s.args)
        .find_map(|arg| match arg {
            Arg::Keys(kind) => Some(*kind),
            _ => None,
        })
}

/// The model that an op writes or reads.
fn model_of(op: &Op) -> Option<ModelId> {
    match op {
        Op::Select { model, .. }
        | Op::Lock { model, .. }
        | Op::Counts { model, .. }
        | Op::Group { model, .. }
        | Op::Page { model, .. }
        | Op::Insert { model, .. }
        | Op::InsertMany { model, .. }
        | Op::Update { model, .. }
        | Op::UpdateMany { model, .. }
        | Op::Delete { model, .. }
        | Op::Take { model, .. }
        | Op::Upsert { model, .. } => Some(*model),
        Op::Fixed { .. } => None,
    }
}

fn kinds_of(columns: &[Column], model: Option<&Model>) -> Result<Arc<[Kind]>, String> {
    let mut kinds = Vec::with_capacity(columns.len());
    for column in columns {
        kinds.push(match column {
            Column::Field(id) => model
                .and_then(|m| m.fields.get(usize::from(id.0)))
                .map(|f| f.kind)
                .ok_or_else(|| format!("result column {} is not a field of the model", id.0))?,
            Column::Number(kind) => *kind,
            Column::Owner | Column::Changed => Kind::Bool,
        });
    }
    Ok(kinds.into())
}

/// The rule that the core checks for a duplicate key: `constraint(table, [key], "pkey")`.
fn primary_rule(model: Option<&Model>) -> String {
    model
        .and_then(|m| m.fields.get(usize::from(m.key.0)).map(|key| constraint(&m.table, &[key.name.as_ref()], "pkey")))
        .unwrap_or_default()
}

#[cfg(test)]
mod fixed_sql {
    use v2_db::model::Catalog;
    use v2_db::op::Op;

    #[test]
    fn is_refused_and_names_postgres() {
        let op = Op::Fixed { sql: "SELECT 1".into(), params: Vec::new(), columns: 1, writes: false };
        let Err(why) = super::prepare(&Catalog::default(), &op) else { panic!("must be refused") };
        assert!(why.contains("PostgreSQL only"), "{why}");
    }
}
