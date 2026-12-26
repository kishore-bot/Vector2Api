//! Decodes the catalog: models, fields, references and unique rules.

use v2_sdk::Val;

use crate::cells::{boolean, datum, fields, id, ids, list, option, text};
use crate::error::{Error, Res};
use crate::model::{
    Catalog, Field, FieldId, Kind, Made, Model, ModelId, OnDelete, Reference, Unique,
};

/// The whole catalog: a struct with one field, the models.
pub fn catalog(raw: &Val) -> Res<Catalog> {
    const AT: &str = "decode_catalog";
    let items = fields(raw, 1, AT)?;
    let models = list(&items[0], AT)?
        .iter()
        .map(model)
        .collect::<Res<Vec<_>>>()?;
    Ok(Catalog { models })
}

/// Nine fields: name, table, fields, key, tenant, deleted, version, unique, index.
fn model(raw: &Val) -> Res<Model> {
    const AT: &str = "decode_model";
    let f = fields(raw, 9, AT)?;
    let field_list = list(&f[2], AT)?
        .iter()
        .map(field)
        .collect::<Res<Vec<_>>>()?;
    let unique = list(&f[7], AT)?
        .iter()
        .map(unique)
        .collect::<Res<Vec<_>>>()?;
    let index = list(&f[8], AT)?
        .iter()
        .map(|cell| field_ids(cell, AT))
        .collect::<Res<Vec<_>>>()?;
    Ok(Model {
        name: text(&f[0], AT)?.into(),
        table: text(&f[1], AT)?.into(),
        fields: field_list,
        key: FieldId(id(&f[3], AT)?),
        tenant: opt_field(&f[4], AT)?,
        deleted: opt_field(&f[5], AT)?,
        version: opt_field(&f[6], AT)?,
        unique,
        index,
    })
}

/// Eight fields: name, kind, nullable, made, default, refers, encrypted, searchable.
fn field(raw: &Val) -> Res<Field> {
    const AT: &str = "decode_field";
    let f = fields(raw, 8, AT)?;
    let made = match option(&f[3]) {
        Some(value) => Some(made(text(value, AT)?)?),
        None => None,
    };
    let default = match option(&f[4]) {
        Some(value) => Some(datum(value, AT, 0)?),
        None => None,
    };
    let refers = match option(&f[5]) {
        Some(value) => Some(reference(value)?),
        None => None,
    };
    Ok(Field {
        name: text(&f[0], AT)?.into(),
        kind: kind(text(&f[1], AT)?)?,
        nullable: boolean(&f[2], AT)?,
        made,
        default,
        refers,
        encrypted: boolean(&f[6], AT)?,
        searchable: boolean(&f[7], AT)?,
    })
}

/// Two fields: model id and what happens on delete.
fn reference(raw: &Val) -> Res<Reference> {
    const AT: &str = "decode_reference";
    let f = fields(raw, 2, AT)?;
    let on_delete = match text(&f[1], AT)? {
        "restrict" => OnDelete::Restrict,
        "cascade" => OnDelete::Cascade,
        "set_null" => OnDelete::SetNull,
        other => {
            return Err(Error::new(
                AT,
                format!("unknown on_delete \"{other}\"; write restrict, cascade or set_null"),
            ));
        }
    };
    Ok(Reference {
        model: ModelId(id(&f[0], AT)?),
        on_delete,
    })
}

/// Two fields: the field ids of the rule, and whether it counts across tenants.
fn unique(raw: &Val) -> Res<Unique> {
    const AT: &str = "decode_unique";
    let f = fields(raw, 2, AT)?;
    Ok(Unique {
        fields: field_ids(&f[0], AT)?,
        across_tenants: boolean(&f[1], AT)?,
    })
}

fn field_ids(raw: &Val, at: &str) -> Res<Vec<FieldId>> {
    Ok(ids(raw, at)?.into_iter().map(FieldId).collect())
}

fn opt_field(raw: &Val, at: &str) -> Res<Option<FieldId>> {
    match option(raw) {
        Some(value) => Ok(Some(FieldId(id(value, at)?))),
        None => Ok(None),
    }
}

fn kind(name: &str) -> Res<Kind> {
    Ok(match name {
        "bool" => Kind::Bool,
        "int" => Kind::Int,
        "float" => Kind::Float,
        "text" => Kind::Text,
        "date" => Kind::Date,
        "time" => Kind::Time,
        "uuid" => Kind::Uuid,
        "decimal" => Kind::Decimal,
        "json" => Kind::Json,
        other => {
            return Err(Error::new(
                "decode_field",
                format!("unknown kind \"{other}\"; write one of bool, int, float, text, date, time, uuid, decimal, json"),
            ));
        }
    })
}

fn made(name: &str) -> Res<Made> {
    Ok(match name {
        "key" => Made::Key,
        "now" => Made::Now,
        "version" => Made::Version,
        other => {
            return Err(Error::new(
                "decode_field",
                format!("unknown made \"{other}\"; write key, now or version"),
            ));
        }
    })
}
