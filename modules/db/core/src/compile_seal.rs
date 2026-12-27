//! Sealing in a compiled program: the values of a write become sealed values, the
//! hash of a searchable one is written beside it, and the key of the row is bound.

use std::sync::Arc;

use crate::compile::Build;
use crate::error::Res;
use crate::model::{FieldId, ModelId};
use crate::op::{Put, Slot};
use crate::plan::{Cond, Sign, Value};
use crate::program::Source;
use crate::seal::Column;

impl Build<'_> {
    /// Whether one of these fields of the model is encrypted.
    pub(crate) fn seals(&self, model: ModelId, fields: impl Iterator<Item = FieldId>) -> Res<bool> {
        for field in fields {
            if self.field(model, field)?.encrypted {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Seals the encrypted values of new rows, or of the rows of `set_many`.
    /// `many` when each slot holds a list.
    pub(crate) fn seal_new(&mut self, model: ModelId, written: &mut Vec<(FieldId, Slot)>, many: bool) -> Res<()> {
        if !self.seals(model, written.iter().map(|(field, _)| *field))? {
            return Ok(());
        }
        let owner = self.model(model)?;
        let row = written
            .iter()
            .find(|(field, _)| *field == owner.key)
            .map(|(_, slot)| *slot)
            .ok_or_else(|| self.fail("a row with an encrypted field needs its key in add(...)"))?;
        let mut blind = Vec::new();
        for (field, slot) in written.iter_mut() {
            if !self.field(model, *field)?.encrypted {
                continue;
            }
            let column = Column::of(owner, *field);
            let value = *slot;
            *slot = self.sealed(value, row, &column, many);
            if let Some(beside) = owner.blind_of(*field) {
                blind.push((beside, self.hashed(value, &column, many)));
            }
        }
        written.extend(blind);
        Ok(())
    }

    /// The same for the new values of a `change` or a `save`: `row` is the key of
    /// the one row that is written.
    pub(crate) fn seal_puts(&mut self, model: ModelId, puts: &mut Vec<(FieldId, Put)>, row: Slot) -> Res<()> {
        let owner = self.model(model)?;
        let mut blind = Vec::new();
        for (field, put) in puts.iter_mut() {
            if !self.field(model, *field)?.encrypted {
                continue;
            }
            let Put::Slot(value) = *put else {
                return Err(self.fail("an encrypted field takes a whole new value"));
            };
            let column = Column::of(owner, *field);
            *put = Put::Slot(self.sealed(value, row, &column, false));
            if let Some(beside) = owner.blind_of(*field) {
                blind.push((beside, Put::Slot(self.hashed(value, &column, false))));
            }
        }
        puts.extend(blind);
        Ok(())
    }

    /// The key that `where=` of a change names with `==`. A change of an encrypted
    /// field is for that one row.
    pub(crate) fn key_of_change(&mut self, model: ModelId, wheres: &[Cond]) -> Res<Slot> {
        let owner = self.model(model)?;
        let found = wheres.iter().find_map(|cond| match cond {
            Cond::Compare { field, sign: Sign::Equal, value } if *field == owner.key && !matches!(value, Value::Column(_)) => {
                Some(value)
            }
            _ => None,
        });
        let Some(value) = found else {
            return Err(self.fail(format!(
                "a change of an encrypted field is bound to one row: put {} == the key into where=, or use save",
                self.field(model, owner.key)?.name
            )));
        };
        self.field_slot(model, owner.key, value)
    }

    fn sealed(&mut self, value: Slot, row: Slot, column: &Arc<Column>, many: bool) -> Slot {
        self.slot(Source::Seal {
            of: Box::new(Source::Slot(value)),
            key: Box::new(Source::Slot(row)),
            column: Arc::clone(column),
            many,
        })
    }

    fn hashed(&mut self, value: Slot, column: &Arc<Column>, many: bool) -> Slot {
        self.slot(Source::Blind { of: Box::new(Source::Slot(value)), column: Arc::clone(column), many })
    }
}
