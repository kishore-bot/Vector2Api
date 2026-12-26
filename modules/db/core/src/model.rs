//! Tables as data. Made once at startup from the model classes.

use std::sync::Arc;

use crate::datum::Datum;
use crate::shape::Shape;

/// The place of a model in the [`Catalog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ModelId(pub u16);

/// The place of a field in its [`Model`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FieldId(pub u16);

/// The models of one database.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub models: Vec<Model>,
}

#[derive(Clone, Debug)]
pub struct Model {
    /// The name of the class, for messages.
    pub name: Box<str>,
    pub table: Box<str>,
    pub fields: Vec<Field>,
    pub key: FieldId,
    /// The engine fills it from the request and adds it to every condition.
    pub tenant: Option<FieldId>,
    /// Set instead of removing the row. Reads skip rows where it is set.
    pub deleted: Option<FieldId>,
    /// Counted up by every change.
    pub version: Option<FieldId>,
    pub unique: Vec<Unique>,
    pub index: Vec<Vec<FieldId>>,
}

#[derive(Clone, Debug)]
pub struct Field {
    /// Also the name of the column.
    pub name: Box<str>,
    pub kind: Kind,
    pub nullable: bool,
    pub made: Option<Made>,
    pub default: Option<Datum>,
    pub refers: Option<Reference>,
    /// Sealed before it is stored. It cannot be compared, sorted or unique.
    pub encrypted: bool,
    pub searchable: bool,
    /// What a JSON field holds. Set for every field of kind `Json` that Python
    /// declares, and for no other.
    pub shape: Option<Arc<Shape>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Float,
    Text,
    Date,
    /// A moment in UTC.
    Time,
    Uuid,
    Decimal,
    /// A list or an object, stored as JSON and checked by the engine.
    Json,
}

/// Who gives the value of a new row when the code does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Made {
    /// The database counts an `Int`. A `Uuid` is made from the time (version 7).
    Key,
    Now,
    Version,
}

#[derive(Clone, Copy, Debug)]
pub struct Reference {
    pub model: ModelId,
    pub on_delete: OnDelete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnDelete {
    Restrict,
    Cascade,
    SetNull,
}

#[derive(Clone, Debug)]
pub struct Unique {
    pub fields: Vec<FieldId>,
    /// Counts for the whole table and not for each tenant alone.
    pub across_tenants: bool,
}

impl Catalog {
    /// # Panics
    /// The number is not from this catalog.
    #[must_use]
    pub fn model(&self, id: ModelId) -> &Model {
        &self.models[usize::from(id.0)]
    }
}

impl Model {
    /// # Panics
    /// The number is not from this model.
    #[must_use]
    pub fn field(&self, id: FieldId) -> &Field {
        &self.fields[usize::from(id.0)]
    }
}
