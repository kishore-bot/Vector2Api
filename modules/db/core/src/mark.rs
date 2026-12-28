//! Which field of a model a fault is about. A name that is no field of the model,
//! or that is its tenant, is never given.

use crate::driver::Fault;
use crate::failure::{Failure, Mark};
use crate::fault_name::field_name;
use crate::model::{Catalog, Model, ModelId};
use crate::names::constraint;
use crate::op::Op;

/// `failure` with one entry for each of `fields`.
pub(crate) fn with<'a>(
    failure: Failure,
    model: &Model,
    fields: impl IntoIterator<Item = &'a str>,
    rule: &'static str,
) -> Failure {
    let tenant = model.tenant.map(|id| field_name(model, id));
    let marks: Vec<Mark> = fields
        .into_iter()
        .filter(|name| Some(*name) != tenant)
        .map(|name| Mark { field: name.into(), rule })
        .collect();
    match marks.is_empty() {
        true => failure,
        false => Failure::Marked(Box::new(failure), marks),
    }
}

/// A row that is still used, or a rule of a column.
pub(crate) fn of_fault(catalog: &Catalog, op: &Op, fault: Fault) -> Failure {
    let model = |id: ModelId| catalog.models.get(usize::from(id.0));
    match (&fault, op) {
        // The client named the row by its key, so that is the input to mark.
        (Fault::InUse { .. }, Op::Delete { model: id, .. } | Op::Update { model: id, .. } | Op::Take { model: id, .. }) => {
            match model(*id) {
                Some(model) => {
                    let key = field_name(model, model.key);
                    with(Failure::Fault(fault), model, [key], "in_use")
                }
                None => Failure::Fault(fault),
            }
        }
        (
            Fault::Column { rule, name, .. },
            Op::Insert { model: id, .. }
            | Op::InsertMany { model: id, .. }
            | Op::Update { model: id, .. }
            | Op::UpdateMany { model: id, .. }
            | Op::Upsert { model: id, .. }
            | Op::Take { model: id, .. },
        ) => {
            let rule = *rule;
            let found = model(*id).and_then(|model| Some((model, column(model, name)?)));
            match found {
                Some((model, field)) => with(Failure::Fault(fault), model, [field], rule),
                None => Failure::Fault(fault),
            }
        }
        _ => Failure::Fault(fault),
    }
}

/// The field with this column name, or whose own check has this name.
fn column<'a>(model: &'a Model, name: &str) -> Option<&'a str> {
    model
        .fields
        .iter()
        .map(|field| &*field.name)
        .find(|field| *field == name || constraint(&model.table, &[field], "check") == name)
}
