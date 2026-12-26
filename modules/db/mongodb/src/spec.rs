//! The small facts that a prepared statement keeps from the catalog: field names
//! with their kinds, and collections whose handle is made once.

use std::sync::{Arc, OnceLock};

use mongodb::bson::raw::RawDocumentBuf;
use mongodb::bson::{Bson, Document};
use mongodb::{Collection, Database};
use v2_db::model::{Field, FieldId, Kind, Model};

/// The hidden field that a lock counts up. Writing it is what makes a second
/// transaction see a write conflict; old data without it is fine.
pub(crate) const LOCK: &str = "vector2_lock";
/// The key counters of the int keys, as 1.0.0 named it.
pub(crate) const COUNTERS: &str = "vector2_counters";
/// Fields that start so are the module's own.
pub(crate) const OWN: &str = "vector2_";
/// The most rows that a subquery or a cascade may hold. More is an error.
pub(crate) const MAX_KEYS: usize = 100_000;

/// The hidden field with the words of a searchable field, as 1.0.0 named it.
pub(crate) fn words_field(name: &str) -> Box<str> {
    format!("{OWN}words_{name}").into()
}

/// One field of the catalog, as a statement needs it.
#[derive(Clone, Debug)]
pub(crate) struct Key {
    pub name: Box<str>,
    pub kind: Kind,
    pub nullable: bool,
}

impl Key {
    pub fn of(field: &Field) -> Self {
        Self { name: field.name.clone(), kind: field.kind, nullable: field.nullable }
    }
}

/// The field with that number.
pub(crate) fn field(model: &Model, id: FieldId) -> Result<&Field, String> {
    model
        .fields
        .get(usize::from(id.0))
        .ok_or_else(|| format!("field {} of {} does not exist", id.0, model.name))
}

pub(crate) fn key(model: &Model, id: FieldId) -> Result<Key, String> {
    field(model, id).map(Key::of)
}

/// The columns that a statement gives, in the order of the `Op`, with the class
/// of the model for the message about a row that lacks one.
#[derive(Debug)]
pub(crate) struct Given {
    pub model: Box<str>,
    pub keys: Box<[Key]>,
}

impl Given {
    pub fn projection(&self) -> Document {
        projection(self.keys.iter().map(|column| &*column.name))
    }
}

pub(crate) fn columns(model: &Model, ids: &[FieldId]) -> Result<Arc<Given>, String> {
    let keys = ids.iter().map(|id| key(model, *id)).collect::<Result<_, _>>()?;
    Ok(Arc::new(Given { model: model.name.clone(), keys }))
}

/// A collection. The handle allocates, so it is made once and kept.
#[derive(Debug)]
pub(crate) struct Coll {
    pub name: Box<str>,
    handle: OnceLock<Collection<RawDocumentBuf>>,
}

impl Coll {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), handle: OnceLock::new() }
    }

    pub fn get(&self, db: &Database) -> &Collection<RawDocumentBuf> {
        self.handle.get_or_init(|| db.collection(&self.name))
    }
}

/// A document with one entry.
pub(crate) fn one(key: &str, value: impl Into<Bson>) -> Document {
    let mut document = Document::new();
    document.insert(key, value);
    document
}

/// The projection of these fields. With none of them only `_id` comes back, so
/// the rows can still be counted.
pub(crate) fn projection<'a>(names: impl IntoIterator<Item = &'a str>) -> Document {
    let mut document = Document::new();
    for name in names {
        document.insert(name, 1);
    }
    let id = i32::from(document.is_empty());
    document.insert("_id", id);
    document
}
