//! `Sorted()` in a compiled program: every write of such a text writes its sort
//! key into the hidden column, in the same statement, and `order=` on the text
//! goes by that column. Conditions stay on the text itself.

use crate::compile::Build;
use crate::error::Res;
use crate::model::{FieldId, Kind, ModelId};
use crate::op::{Put, Slot};
use crate::plan::{Order, Sum};
use crate::program::Source;

impl Build<'_> {
    /// Adds the keys of new rows, or of the rows of `set_many`. `many` when each
    /// slot holds a list. Before sealing: no sorted field is sealed.
    pub(crate) fn sort_new(&mut self, model: ModelId, written: &mut Vec<(FieldId, Slot)>, many: bool) -> Res<()> {
        let owner = self.model(model)?;
        let keys: Vec<(FieldId, Slot)> = written
            .iter()
            .filter_map(|(field, slot)| Some((owner.sorted_of(*field)?, *slot)))
            .collect();
        for (hidden, value) in keys {
            let slot = self.sort_key(value, many);
            written.push((hidden, slot));
        }
        Ok(())
    }

    /// The same for the new values of a change of rows. The key is made from a
    /// value that the program knows, so nothing else can be written.
    pub(crate) fn sort_puts(&mut self, model: ModelId, puts: &mut Vec<(FieldId, Put)>) -> Res<()> {
        let owner = self.model(model)?;
        let mut keys = Vec::new();
        for (field, put) in puts.iter() {
            let Some(hidden) = owner.sorted_of(*field) else { continue };
            let Put::Slot(value) = put else {
                let name = &self.field(model, *field)?.name;
                return Err(self.fail(format!("{name} is Sorted(): it takes a whole new value")));
            };
            keys.push((hidden, *value));
        }
        for (hidden, value) in keys {
            let slot = self.sort_key(value, false);
            puts.push((hidden, Put::Slot(slot)));
        }
        Ok(())
    }

    /// The order as the database reads it: the hidden column for a sorted text.
    pub(crate) fn stored_order(&self, model: ModelId, order: &[Order]) -> Res<Vec<Order>> {
        let owner = self.model(model)?;
        let stored = |item: &Order| Order { field: owner.sorted_of(item.field).unwrap_or(item.field), down: item.down };
        Ok(order.iter().map(stored).collect())
    }

    /// A group orders by its own columns, which hold the text and not its key.
    pub(crate) fn group_order(
        &self,
        model: ModelId,
        by: &[FieldId],
        sums: &[(Sum, Option<FieldId>)],
        order: &[(u16, bool)],
    ) -> Res<()> {
        let owner = self.model(model)?;
        for (place, _) in order {
            let place = usize::from(*place);
            let field = by.get(place).copied().or_else(|| match sums.get(place - by.len()) {
                Some((Sum::Least | Sum::Most, field)) => *field,
                _ => None,
            });
            if let Some(field) = field.filter(|field| owner.sorted_of(*field).is_some()) {
                let name = &self.field(model, field)?.name;
                return Err(self.fail(format!("{name} is Sorted(): a group cannot be ordered by it")));
            }
        }
        Ok(())
    }

    fn sort_key(&mut self, value: Slot, many: bool) -> Slot {
        self.slot_for(Source::SortKey { of: Box::new(Source::Slot(value)), many }, Some(Kind::Text))
    }
}
