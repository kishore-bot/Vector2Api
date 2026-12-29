//! The state of one compilation: the catalog, the dialect, the slots that the
//! statement uses, and the names of its scopes. Names of scopes are made here
//! and never come from a model, so they cannot clash with a field.

use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::Slot;

use crate::dialect::{Bind, Dialect};

pub(crate) struct Cx<'a> {
    pub(crate) catalog: &'a Catalog,
    pub(crate) d: &'a dyn Dialect,
    /// The kind of each slot, by number. `None` for a slot that is not used yet.
    binds: Vec<Option<Bind>>,
    scopes: u32,
    /// Inside an odd number of `NOT`: a condition must not be unknown there for a
    /// row that the `NOT` has to give, and an empty column must stay unknown.
    pub(crate) negated: bool,
}

impl<'a> Cx<'a> {
    pub(crate) fn new(catalog: &'a Catalog, d: &'a dyn Dialect) -> Self {
        Self {
            catalog,
            d,
            binds: Vec::new(),
            scopes: 0,
            negated: false,
        }
    }

    /// The model with this number. The reference lives as long as the catalog,
    /// so the caller may keep it while it changes the compiler.
    pub(crate) fn model(&self, id: ModelId) -> Result<&'a Model, String> {
        self.catalog
            .models
            .get(usize::from(id.0))
            .ok_or_else(|| format!("model {} is not in the catalog; rebuild the plan", id.0))
    }

    /// The placeholder of a slot, with its cast. The slot is recorded with its
    /// kind; the same slot must always be used with the same kind.
    pub(crate) fn arg(&mut self, slot: Slot, kind: Kind, list: bool) -> Result<String, String> {
        let bind = Bind { kind, list };
        let index = usize::from(slot.0);
        if self.binds.len() <= index {
            self.binds.resize(index + 1, None);
        }
        match self.binds[index] {
            Some(old) if old != bind => {
                return Err(format!(
                    "value {} is used as {old:?} and as {bind:?}; give each value one kind",
                    slot.0
                ));
            }
            _ => self.binds[index] = Some(bind),
        }
        Ok(self.d.cast(&self.d.param(slot.0), bind))
    }

    /// The clock of the database, plus the seconds in a slot.
    pub(crate) fn clock(&mut self, plus: Option<Slot>) -> Result<String, String> {
        let seconds = match plus {
            Some(slot) => Some(self.arg(slot, Kind::Int, false)?),
            None => None,
        };
        Ok(self.d.clock(seconds.as_deref()))
    }

    /// Records the kind of a slot that a script reads as an item or in a table,
    /// without any text. The slot must still be used with the same kind.
    pub(crate) fn register(&mut self, slot: Slot, kind: Kind, list: bool) -> Result<(), String> {
        let bind = Bind { kind, list };
        let index = usize::from(slot.0);
        if self.binds.len() <= index {
            self.binds.resize(index + 1, None);
        }
        match self.binds[index] {
            Some(old) if old != bind => Err(format!(
                "value {} is used as {old:?} and as {bind:?}; give each value one kind",
                slot.0
            )),
            _ => {
                self.binds[index] = Some(bind);
                Ok(())
            }
        }
    }

    /// A new scope name, for a table, a subquery or a common table expression.
    pub(crate) fn scope(&mut self) -> String {
        self.scopes += 1;
        format!("s{}", self.scopes)
    }

    /// `alias."name"`: a column of a row in scope.
    pub(crate) fn column(&self, alias: &str, name: &str) -> String {
        format!("{}.{}", self.d.quote(alias), self.d.quote(name))
    }

    /// The column of `field`, in the form in which it is compared and sorted.
    pub(crate) fn compared(&self, alias: &str, field: &Field) -> String {
        self.d.by_bytes(self.column(alias, &field.name), field.searchable)
    }

    /// `"table" AS "alias"`.
    pub(crate) fn table(&self, model: &Model, alias: &str) -> String {
        format!("{} AS {}", self.d.quote(&model.table), self.d.quote(alias))
    }

    /// Every slot from 0 up to the highest must be used. Returns the kinds in order.
    pub(crate) fn finish(self) -> Result<Vec<Bind>, String> {
        let mut out = Vec::with_capacity(self.binds.len());
        for (index, bind) in self.binds.into_iter().enumerate() {
            match bind {
                Some(bind) => out.push(bind),
                None => {
                    return Err(format!(
                        "value {index} is never used in the statement; the plan has a gap in its values"
                    ));
                }
            }
        }
        Ok(out)
    }
}

/// The field with this number in `model`.
pub(crate) fn field_of(model: &Model, id: FieldId) -> Result<&Field, String> {
    model
        .fields
        .get(usize::from(id.0))
        .ok_or_else(|| format!("field {} is not in model {}; rebuild the plan", id.0, model.name))
}

/// The field must hold text, for the text operators.
pub(crate) fn text_field<'f>(field: &'f Field, what: &str) -> Result<&'f Field, String> {
    if field.kind == Kind::Text {
        Ok(field)
    } else {
        Err(format!(
            "{what} needs a text field, but {} is {:?}",
            field.name, field.kind
        ))
    }
}
