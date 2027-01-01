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

impl Catalog {
    /// Whether any model has a duration field.
    #[must_use]
    pub fn has_durations(&self) -> bool {
        self.models.iter().any(|model| model.fields.iter().any(|field| field.kind == Kind::Duration))
    }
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
    /// The most bytes of a value. Above 0 for a field of kind `Bytes`, else 0.
    pub max_bytes: u32,
}

/// The end of the name of the hash column of `Encrypted(search=True)`.
pub const BLIND: &str = "_blind";

/// The end of the name of the hidden column of `Sorted()`. The 1 is the version
/// of the order: when a new `icu_collator` orders otherwise, it goes up, and
/// `migrate` makes a new column and fills it.
pub const SORTED: &str = "_sorted1";

/// The longest limit a `Bytes` field can name. MongoDB stops a row at 16 MiB.
pub const MAX_FIELD_BYTES: u32 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Float,
    Text,
    Date,
    /// A time of day without a zone, as its text `14:30:00[.ffffff]`, which
    /// sorts as the times do.
    TimeOfDay,
    /// A length of time in microseconds.
    Duration,
    /// A moment in UTC.
    Time,
    Uuid,
    Decimal,
    /// Raw bytes, base64url in JSON. Only equality filters.
    Bytes,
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
    /// The sort key of the `Sorted()` field that the name says (see [`SORTED`]).
    Sorted,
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
    /// The hidden column beside an encrypted field that can be asked with `==`.
    #[must_use]
    pub fn blind_of(&self, id: FieldId) -> Option<FieldId> {
        let field = self.fields.get(usize::from(id.0)).filter(|field| field.encrypted)?;
        let name = format!("{}{BLIND}", field.name);
        let found = self.fields.iter().position(|other| *other.name == name)?;
        u16::try_from(found).ok().map(FieldId)
    }

    /// The hidden column that holds the order of a `Sorted()` field.
    #[must_use]
    pub fn sorted_of(&self, id: FieldId) -> Option<FieldId> {
        let field = self.fields.get(usize::from(id.0))?;
        let found = self.fields.iter().position(|other| {
            other.made == Some(Made::Sorted) && other.name.strip_suffix(SORTED) == Some(&*field.name)
        })?;
        u16::try_from(found).ok().map(FieldId)
    }

    /// # Panics
    /// The number is not from this model.
    #[must_use]
    pub fn field(&self, id: FieldId) -> &Field {
        &self.fields[usize::from(id.0)]
    }
}
