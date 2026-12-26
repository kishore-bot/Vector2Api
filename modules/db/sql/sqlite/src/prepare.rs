//! What the driver keeps of an `Op` after startup: the script from `v2-sql` with
//! the kind of each result column, and the names that a fault needs (the unique
//! rules, the one link a statement writes, the fields of the model).

use std::sync::Arc;

use rusqlite::types::Value;
use v2_db::model::{Catalog, FieldId, Kind, Model, ModelId};
use v2_db::names::constraint;
use v2_db::op::{Op, Put};
use v2_sql::{Arg, Column, Role, Script, Statement};

/// One statement with the kinds of its columns.
#[derive(Debug)]
pub(crate) struct Step {
    pub(crate) statement: Statement,
    pub(crate) kinds: Arc<[Kind]>,
}

/// A unique rule of the model: its columns as a set, and the name the database
/// rule has in the migration (`v2_db::names::constraint`).
#[derive(Debug)]
pub(crate) struct Taken {
    pub(crate) columns: Vec<String>,
    pub(crate) rule: String,
}

#[derive(Debug)]
pub(crate) struct Names {
    pub(crate) table: Box<str>,
    /// Every field name of the model, by `FieldId`.
    pub(crate) fields: Vec<Box<str>>,
    pub(crate) taken: Vec<Taken>,
    /// The one link that the statement writes, when it writes exactly one.
    pub(crate) link: Option<Box<str>>,
    /// A delete: a foreign key or trigger fault means that other rows still point to it.
    pub(crate) delete: bool,
}

#[derive(Debug)]
pub(crate) struct Plan {
    pub(crate) steps: Vec<Step>,
    pub(crate) sort_by_key: Option<u16>,
    pub(crate) names: Names,
}

/// A prepared `Op`. Cloning it shares the plan, so a request sends it to its thread
/// without copying the text.
#[derive(Clone, Debug)]
pub struct Prepared(pub(crate) Arc<Plan>);

/// Prepares one `Op` for SQLite.
///
/// # Errors
/// The op does not fit the catalog or SQLite. The text says what to change.
pub fn prepare(catalog: &Catalog, op: &Op) -> Result<Prepared, String> {
    let script: Script = v2_sql::script(catalog, op, &v2_sql::Sqlite)?;
    let model_id = model_of(op).ok_or_else(|| "this statement names no model".to_owned())?;
    let model = catalog
        .models
        .get(usize::from(model_id.0))
        .ok_or_else(|| format!("model {} is not in the catalog", model_id.0))?;
    let mut steps = Vec::with_capacity(script.steps.len());
    for statement in script.steps {
        let kinds: Arc<[Kind]> = statement
            .columns
            .iter()
            .map(|column| kind_of(model, column))
            .collect::<Result<Vec<_>, _>>()?
            .into();
        steps.push(Step { statement, kinds });
    }
    Ok(Prepared(Arc::new(Plan {
        steps,
        sort_by_key: script.sort_by_key,
        names: names_of(model, op),
    })))
}

fn kind_of(model: &Model, column: &Column) -> Result<Kind, String> {
    match column {
        Column::Field(id) => model
            .fields
            .get(usize::from(id.0))
            .map(|field| field.kind)
            .ok_or_else(|| format!("field {} is not in {}", id.0, model.name)),
        Column::Number(kind) => Ok(*kind),
        Column::Owner | Column::Changed => Ok(Kind::Int),
    }
}

fn names_of(model: &Model, op: &Op) -> Names {
    let name = |id: FieldId| model.fields.get(usize::from(id.0)).map_or("", |field| &*field.name);
    let key = name(model.key).to_owned();
    let mut taken = vec![Taken {
        columns: vec![key.clone()],
        rule: constraint(&model.table, &[key.as_str()], "pkey"),
    }];
    for unique in &model.unique {
        let mut columns: Vec<&str> = unique.fields.iter().map(|id| name(*id)).collect();
        if let Some(tenant) = model.tenant.filter(|_| !unique.across_tenants) {
            // As the migration makes the rule: the tenant first, once.
            let tenant = name(tenant);
            columns.retain(|column| *column != tenant);
            columns.insert(0, tenant);
        }
        let rule = constraint(&model.table, &columns, "key");
        taken.push(Taken {
            columns: columns.iter().map(|column| (*column).to_owned()).collect(),
            rule,
        });
    }
    let links: Vec<FieldId> = written(op)
        .iter()
        .copied()
        .filter(|id| model.fields.get(usize::from(id.0)).is_some_and(|field| field.refers.is_some()))
        .collect();
    Names {
        table: model.table.clone(),
        fields: model.fields.iter().map(|field| field.name.clone()).collect(),
        taken,
        link: match links.as_slice() {
            [only] => Some(name(*only).into()),
            _ => None,
        },
        delete: matches!(op, Op::Delete { .. }),
    }
}

impl Names {
    /// The rule of a unique fault, from the message `UNIQUE constraint failed:
    /// table.a, table.b`. SQLite names the columns only, so they are matched as a set.
    #[must_use]
    pub(crate) fn taken_rule(&self, message: &str) -> String {
        let listed = message.rsplit_once(": ").map_or(message, |(_, list)| list);
        let mut columns: Vec<&str> = listed.split(", ").map(|part| part.rsplit('.').next().unwrap_or(part)).collect();
        columns.sort_unstable();
        for taken in &self.taken {
            let mut known: Vec<&str> = taken.columns.iter().map(String::as_str).collect();
            known.sort_unstable();
            if known == columns {
                return taken.rule.clone();
            }
        }
        constraint(&self.table, &columns, "key")
    }

    /// The name of the field that a broken link points from, or empty.
    #[must_use]
    pub(crate) fn link_name(&self) -> String {
        self.link.as_deref().unwrap_or_default().to_owned()
    }

    /// The name of a field by its place.
    #[must_use]
    pub(crate) fn field(&self, id: FieldId) -> String {
        self.fields.get(usize::from(id.0)).map_or_else(String::new, |name| name.to_string())
    }
}

/// The model that the statement writes or reads.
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

/// The fields that a write puts a value in.
fn written(op: &Op) -> Vec<FieldId> {
    let puts = |list: &[(FieldId, Put)]| list.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let slots = |list: &[(FieldId, v2_db::op::Slot)]| list.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    match op {
        Op::Insert { values, .. } => puts(values),
        Op::Update { set, .. } => puts(set),
        Op::Upsert { values, .. } => puts(values),
        Op::InsertMany { values, .. } => slots(values),
        Op::UpdateMany { set, .. } => slots(set),
        _ => Vec::new(),
    }
}

/// Which statement arguments are lists: the first one names the places.
pub(crate) fn list_slot(args: &[Arg]) -> Option<u16> {
    args.iter().find_map(|arg| match arg {
        Arg::Item(slot, _) => Some(*slot),
        Arg::Rows(pairs) => pairs.first().map(|(slot, _)| *slot),
        _ => None,
    })
}

/// True for a write role: its changed rows count.
pub(crate) fn writes(role: Role) -> bool {
    matches!(role, Role::Insert { .. } | Role::Write | Role::AddNew | Role::ChangeFound)
}

/// A cell of a key or of an owner count.
pub(crate) fn number(cell: &Value) -> Option<i64> {
    match cell {
        Value::Integer(number) => Some(*number),
        _ => None,
    }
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
