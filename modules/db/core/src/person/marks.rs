//! The marks as Python sends them beside the catalog:
//! `[[model, field, "person" | "personal" | "not_personal", erase, reason], ..]`.

use std::collections::{BTreeMap, BTreeSet};

use v2_sdk::{Error, Val};

use crate::cells::{fields, id, list, text};
use crate::model::{Catalog, FieldId, ModelId};

const AT: &str = "db.person";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Delete,
    Blank,
    Keep,
}

/// One `Person` mark.
#[derive(Clone, Debug)]
pub(crate) struct Owner {
    pub(crate) field: FieldId,
    pub(crate) mode: Mode,
    pub(crate) reason: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Marks {
    /// The `Person` fields of each marked model.
    pub(crate) owners: BTreeMap<ModelId, Vec<Owner>>,
    pub(crate) personal: BTreeSet<(ModelId, FieldId)>,
    pub(crate) not_personal: BTreeSet<(ModelId, FieldId)>,
}

pub(crate) fn decode(catalog: &Catalog, raw: &Val) -> Result<Marks, Error> {
    let mut marks = Marks::default();
    for item in list(raw, AT)? {
        let f = fields(item, 5, AT)?;
        let (model, field) = (ModelId(id(&f[0], AT)?), FieldId(id(&f[1], AT)?));
        let found = catalog.models.get(usize::from(model.0)).filter(|found| usize::from(field.0) < found.fields.len());
        let Some(found) = found else {
            return Err(Error::failed("E_INTERNAL", "a mark names a field that is not in the catalog"));
        };
        let here = || format!("{}.{}", found.name, found.field(field).name);
        match text(&f[2], AT)? {
            "person" => {
                let mode = match text(&f[3], AT)? {
                    "delete" => Mode::Delete,
                    "blank" => Mode::Blank,
                    "keep" => Mode::Keep,
                    _ => {
                        let why = format!("{}: Person(erase=...) is \"delete\", \"blank\" or \"keep\"", here());
                        return Err(Error::refused("E_VALIDATION", why));
                    }
                };
                let reason = text(&f[4], AT)?.trim().to_owned();
                marks.owners.entry(model).or_default().push(Owner { field, mode, reason });
            }
            "personal" => {
                marks.personal.insert((model, field));
            }
            "not_personal" => {
                marks.not_personal.insert((model, field));
            }
            other => return Err(Error::failed("E_INTERNAL", format!("unknown mark {other:?}"))),
        }
    }
    Ok(marks)
}
