//! What the compiler gives a driver: the SQL text, the kind of each slot, and
//! the meaning of each result column.

use v2_db::model::{FieldId, Kind};

use crate::dialect::Bind;

/// One column of a result, in the order that the statement returns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    /// A field of the model.
    Field(FieldId),
    /// A count or an aggregate, with the kind of the number. Also a value that is no
    /// field of the written model: the key of an owner that is locked.
    Number(Kind),
    /// The owner check of a write with `owned`: false when the owner row is missing.
    Owner,
    /// The marker of a changed row in an update with `owned`: NULL for no change.
    Changed,
}

/// One statement, ready for a driver. Slot `n` is placeholder `n + 1`.
#[derive(Clone, Debug, PartialEq)]
pub struct Compiled {
    pub sql: String,
    /// The kind of each slot, in slot order.
    pub binds: Vec<crate::dialect::Bind>,
    pub columns: Vec<Column>,
}

impl Compiled {
    /// The kind of one slot.
    #[must_use]
    pub fn bind(&self, slot: usize) -> Option<Bind> {
        self.binds.get(slot).copied()
    }
}
