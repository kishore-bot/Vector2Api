//! What a rule says about the rows that a call wrote. The rule is asked in the
//! database, about the rows as they are stored, when every step of the function has
//! run and before the commit. One row that it does not hold for undoes the call.

use crate::compile::Build;
use crate::error::Res;
use crate::failure::Failure;
use crate::model::{FieldId, ModelId};
use crate::op::{Filter, Op, Slot};
use crate::plan::{Cond, Refusal, Sign, Value};
use crate::program::{Need, Source};

/// A rule on the rows of `model` that a call writes.
#[derive(Clone, Debug)]
pub struct After {
    pub model: ModelId,
    pub cond: Cond,
    /// The columns of the model that the rule reads: a change of other columns
    /// cannot change what it says.
    pub fields: Vec<FieldId>,
    /// The rule can say no to a new row.
    pub new: bool,
}

/// How the written rows are found again.
#[derive(Clone, Copy, Debug)]
pub enum Key {
    One(Slot),
    /// The slot holds the list of the keys.
    Many(Slot),
    /// The database made the key; the statement gives it in this column.
    Given { op: usize, column: u16, many: bool },
}

/// The columns of the model itself that the condition reads.
pub(crate) fn fields_of(cond: &Cond, out: &mut Vec<FieldId>) {
    match cond {
        Cond::Compare { field, .. }
        | Cond::In { field, .. }
        | Cond::InRows { field, .. }
        | Cond::Contains { field, .. }
        | Cond::StartsWith { field, .. }
        | Cond::Search { field, .. } => {
            if !out.contains(field) {
                out.push(*field);
            }
        }
        Cond::All(items) | Cond::Any(items) => items.iter().for_each(|item| fields_of(item, out)),
        Cond::Not(inner) => fields_of(inner, out),
        Cond::Given { part, .. } => fields_of(part, out),
    }
}

/// The value of `key == value` in the conditions: the one row that they name.
pub(crate) fn key_in(wheres: &[Cond], key: FieldId) -> Option<&Value> {
    wheres.iter().find_map(|cond| match cond {
        Cond::Compare { field, sign: Sign::Equal, value } if *field == key && !matches!(value, Value::Column(_)) => Some(value),
        _ => None,
    })
}

impl Build<'_> {
    /// Whether a rule is asked about the rows after a write of these columns.
    pub(crate) fn asks_after(&self, model: ModelId, mut set: impl Iterator<Item = FieldId>) -> bool {
        let Some(after) = self.after.iter().find(|after| after.model == model) else { return false };
        set.any(|field| after.fields.contains(&field))
    }

    /// Whether a rule is asked about a new row.
    pub(crate) fn asks_new(&self, model: ModelId) -> bool {
        self.after.iter().any(|after| after.model == model && after.new)
    }

    /// Asks every rule about the rows in [`Build::written`].
    pub(crate) fn ask_after(&mut self) -> Res<()> {
        for (model, key, unless) in std::mem::take(&mut self.written) {
            let Some(after) = self.after.iter().find(|after| after.model == model) else { continue };
            let owner = self.model(model)?;
            let kind = self.field(model, owner.key)?.kind;
            self.model_now = Some(model);
            let keyed = match key {
                Key::One(slot) => Filter::Compare { field: owner.key, sign: Sign::Equal, slot },
                Key::Many(slot) => Filter::In { field: owner.key, slot },
                Key::Given { op, column, many: false } => {
                    let slot = self.slot_for(Source::Prior { op, column, span: false }, Some(kind));
                    Filter::Compare { field: owner.key, sign: Sign::Equal, slot }
                }
                Key::Given { op, column, many: true } => {
                    let slot = self.slot_for(Source::Priors { op, column }, Some(kind));
                    Filter::In { field: owner.key, slot }
                }
            };
            let mut rows = self.base(model)?;
            rows.push(keyed);
            let holds = Filter::All(self.filter(&after.cond)?.into_iter().collect());
            // A row that a later step removed is in neither number.
            let counts = self.push_op(
                Op::Counts { model, filter: Filter::All(rows), marks: vec![Filter::All(Vec::new()), holds] },
                None,
            );
            self.must(
                counts,
                Need::Alike { unless },
                Failure::Refused(Refusal {
                    code: "E_FORBIDDEN".into(),
                    message: format!("you may not write these values to {}", owner.name).into(),
                }),
            );
        }
        Ok(())
    }
}
