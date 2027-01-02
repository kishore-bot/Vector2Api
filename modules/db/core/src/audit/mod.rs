//! `Model(audit=True)`: the change of a marked model is written to a hash chain of
//! its tenant by triggers of PostgreSQL, in the transaction of the change. The
//! chain is locked at COMMIT, last. An app without a marked model gets nothing:
//! no statement, no lock, no check.

mod text;

use std::collections::BTreeSet;

use crate::fixed::DdlStep;
use crate::model::{BLIND, Catalog, Made, ModelId, OnDelete};
use crate::plan::{Plan, Step};

pub use text::{LIST, PRESENT, Table, grant, verify};

/// The owner of the schema step of the triggers.
pub const OWNER: &str = "vector2.audit";

/// What the database module knows of the marked models of an app.
#[derive(Clone, Debug)]
pub struct Audit {
    /// The first statement of a plan that writes one of them.
    pub(crate) run: std::sync::Arc<str>,
    /// The same for the plans of the erase of a person.
    pub(crate) erase: std::sync::Arc<str>,
    /// The marked models.
    marked: BTreeSet<ModelId>,
    /// The marked models, and those whose removal changes rows of one.
    reach: BTreeSet<ModelId>,
}

/// The marked models with every model that a removal can change them from.
fn reach(catalog: &Catalog, marked: &BTreeSet<ModelId>) -> BTreeSet<ModelId> {
    let mut found = marked.clone();
    loop {
        let before = found.len();
        for (at, model) in (0_u16..).zip(&catalog.models) {
            if !found.contains(&ModelId(at)) {
                continue;
            }
            for reference in model.fields.iter().filter_map(|field| field.refers) {
                if reference.on_delete != OnDelete::Restrict {
                    found.insert(reference.model);
                }
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

/// The audit of an app and the schema step of its triggers. `marked` are the
/// models with `audit=True`, `people` the `Person` fields that an erase removes
/// or empties. With nothing marked, only the step that takes old triggers away.
///
/// # Errors
/// A marked model has no tenant.
pub fn build(
    catalog: &Catalog,
    marked: &BTreeSet<ModelId>,
    people: &[(ModelId, crate::model::FieldId)],
) -> Result<(Option<Audit>, DdlStep), String> {
    let mut tables = Vec::with_capacity(marked.len());
    for &id in marked {
        let model = catalog.models.get(usize::from(id.0)).ok_or("a mark of audit names no model")?;
        let Some(tenant) = model.tenant else {
            return Err(format!(
                "{}: audit=True needs tenant=True, because each tenant has its own chain of entries",
                model.name
            ));
        };
        let column = |field: crate::model::FieldId| model.field(field).name.to_string();
        let names = |keep: &dyn Fn(&crate::model::Field) -> bool| {
            model.fields.iter().filter(|field| keep(field)).map(|field| field.name.to_string()).collect::<Vec<_>>().join(",")
        };
        let hidden = names(&|field| {
            if field.made == Some(Made::Sorted) {
                return true;
            }
            let base = field.name.strip_suffix(BLIND);
            base.is_some_and(|base| model.fields.iter().any(|one| one.encrypted && *one.name == *base))
        });
        let subjects =
            people.iter().filter(|(of, _)| *of == id).map(|(_, field)| column(*field)).collect::<Vec<_>>().join(",");
        tables.push(Table {
            table: model.table.to_string(),
            args: [
                model.name.to_string(),
                column(model.key),
                column(tenant),
                model.deleted.map(column).unwrap_or_default(),
                names(&|field| field.encrypted),
                hidden,
                subjects,
            ],
        });
    }
    let install = text::install(&tables);
    let name = if tables.is_empty() { "audit_triggers_off".to_owned() } else { format!("audit_{}", install.digest) };
    let mut step = DdlStep::new(OWNER, &name, &install.sql);
    step.check = Some(install.check);
    let audit = (!tables.is_empty()).then(|| Audit {
        run: install.run.into(),
        erase: install.erase.into(),
        marked: marked.clone(),
        reach: reach(catalog, marked),
    });
    Ok((audit, step))
}

impl Audit {
    /// The audit of the statements of an erase.
    #[must_use]
    pub(crate) fn for_erase(&self) -> Self {
        Self { run: std::sync::Arc::clone(&self.erase), ..self.clone() }
    }

    /// Whether a run of the plan may write an entry.
    #[must_use]
    pub(crate) fn writes(&self, plan: &Plan) -> bool {
        plan.steps.iter().any(|step| match step {
            Step::Add { model, .. }
            | Step::Change { model, .. }
            | Step::Save { model, .. }
            | Step::Take { model, .. }
            | Step::Put { model, .. }
            | Step::SetMany { model, .. } => self.marked.contains(model),
            Step::Remove { model, .. } => self.reach.contains(model),
            Step::Get { .. }
            | Step::Find { .. }
            | Step::Count { .. }
            | Step::Group { .. }
            | Step::Page { .. }
            | Step::Check { .. } => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Field, FieldId, Kind, Model, Reference};
    use crate::plan::{Answer, Value};

    fn field(name: &str, refers: Option<(u16, OnDelete)>) -> Field {
        Field {
            name: name.into(),
            kind: Kind::Int,
            nullable: false,
            made: None,
            default: None,
            refers: refers.map(|(model, on_delete)| Reference { model: ModelId(model), on_delete }),
            encrypted: false,
            searchable: false,
            shape: None,
            max_bytes: 0,
        }
    }

    fn model(table: &str, fields: Vec<Field>) -> Model {
        Model {
            name: table.into(),
            table: table.into(),
            fields,
            key: FieldId(0),
            tenant: Some(FieldId(1)),
            deleted: None,
            version: None,
            unique: Vec::new(),
            index: Vec::new(),
        }
    }

    /// 0 a folder, 1 an order in a folder (marked), 2 a thing of its own.
    fn catalog() -> Catalog {
        let plain = || vec![field("id", None), field("tenant", None)];
        let mut order = plain();
        order.push(field("folder", Some((0, OnDelete::Cascade))));
        Catalog { models: vec![model("folders", plain()), model("orders", order), model("things", plain())] }
    }

    fn plan(step: Step) -> Plan {
        Plan { name: "p".into(), steps: vec![step], answer: Answer::Nothing }
    }

    fn remove(model: u16) -> Plan {
        plan(Step::Remove { model: ModelId(model), wheres: Vec::new() })
    }

    fn add(model: u16) -> Plan {
        let values = vec![(FieldId(0), Value::Const(crate::datum::Datum::Int(1)))];
        plan(Step::Add { model: ModelId(model), values, each: None })
    }

    /// Only these plans get the extra statement; every other one is compiled as
    /// without audit (`ready::build` passes no statement).
    #[test]
    fn only_the_writes_of_a_marked_model_and_cascades_into_it_are_audited() {
        let marked = BTreeSet::from([ModelId(1)]);
        let (audit, step) = build(&catalog(), &marked, &[]).expect("built");
        let audit = audit.expect("audit");
        assert!(audit.writes(&add(1)) && audit.writes(&remove(1)) && audit.writes(&remove(0)));
        assert!(!audit.writes(&add(0)) && !audit.writes(&add(2)) && !audit.writes(&remove(2)));
        let read = plan(Step::Count { model: ModelId(1), wheres: Vec::new() });
        assert!(!audit.writes(&read));
        assert!(step.check.is_some() && step.sql.contains("CREATE TRIGGER"));
    }

    #[test]
    fn nothing_marked_gives_no_audit_and_a_step_that_takes_triggers_away() {
        let (audit, step) = build(&catalog(), &BTreeSet::new(), &[]).expect("built");
        assert!(audit.is_none() && !step.sql.contains("CREATE TRIGGER") && step.sql.contains("DROP TRIGGER"));
    }

    #[test]
    fn a_marked_model_without_a_tenant_is_refused() {
        let mut catalog = catalog();
        catalog.models[1].tenant = None;
        assert!(build(&catalog, &BTreeSet::from([ModelId(1)]), &[]).unwrap_err().contains("tenant=True"));
    }
}
