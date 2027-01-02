//! Decodes the catalog: models, fields, references and unique rules.

use std::sync::Arc;

use v2_sdk::Val;

use crate::cells::{MAX_DEPTH, boolean, datum, fields, id, ids, int, list, option, parts, text, variant};
use crate::error::{Error, Res};
use crate::model::{
    Catalog, Field, FieldId, Kind, Made, Model, ModelId, OnDelete, Reference, Unique,
};
use crate::shape::{Node, Shape};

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

/// The classes whose tenant cell is left empty. A module table has to say
/// "none" instead, so a forgotten tenant never opens a table to every tenant.
pub fn silent_about_tenant(raw: &Val) -> Res<Vec<String>> {
    const AT: &str = "decode_catalog";
    let items = fields(raw, 1, AT)?;
    let mut out = Vec::new();
    for model in list(&items[0], AT)? {
        let f = fields(model, 9, AT)?;
        if option(&f[4]).is_none() {
            out.push(text(&f[0], AT)?.to_owned());
        }
    }
    Ok(out)
}

/// Nine fields: name, table, fields, key, tenant, deleted, version, unique, index.
fn model(raw: &Val) -> Res<Model> {
    const AT: &str = "decode_model";
    let f = fields(raw, 9, AT)?;
    let mut field_list = list(&f[2], AT)?
        .iter()
        .map(field)
        .collect::<Res<Vec<_>>>()?;
    let class = text(&f[0], AT)?;
    for shape in field_list.iter_mut().filter_map(|field| field.shape.as_mut()) {
        // Just made, so there is one holder.
        if let Some(shape) = Arc::get_mut(shape) {
            shape.name_model(class);
        }
    }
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
        // The text "none" says on purpose that the rows belong to no tenant.
        tenant: match &f[4] {
            Val::Text(word) if word == "none" => None,
            other => opt_field(other, AT)?,
        },
        deleted: opt_field(&f[5], AT)?,
        version: opt_field(&f[6], AT)?,
        unique,
        index,
    })
}

/// Ten fields: name, kind, nullable, made, default, refers, encrypted, searchable,
/// the shape of a JSON field, and the most bytes of a bytes field.
fn field(raw: &Val) -> Res<Field> {
    const AT: &str = "decode_field";
    let f = fields(raw, 10, AT)?;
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
    let name = text(&f[0], AT)?;
    let kind = kind(text(&f[1], AT)?)?;
    let shape = match option(&f[8]) {
        Some(value) => Some(Arc::new(Shape::new(node(value, 0)?))),
        None => None,
    };
    if shape.is_some() != (kind == Kind::Json) {
        return Err(Error::new(AT, format!("field \"{name}\": a shape is for a JSON field, and each one has it")));
    }
    // A default is kept in the form that a value of the field travels in.
    let default = match (&shape, default) {
        (Some(shape), Some(value)) => Some(
            shape
                .document(&value, name)
                .map_err(|fault| Error::new(AT, format!("the default does not fit: {fault:?}")))?,
        ),
        (_, default) => default,
    };
    // Nothing makes a text key: the code gives it, so it is a plain required field.
    let made = made.filter(|made| !(*made == Made::Key && kind == Kind::Text));
    Ok(Field {
        name: name.into(),
        kind,
        nullable: boolean(&f[2], AT)?,
        made,
        default,
        refers,
        encrypted: boolean(&f[6], AT)?,
        searchable: boolean(&f[7], AT)?,
        shape,
        max_bytes: u32::try_from(int(&f[9], AT)?).map_err(|_| Error::new(AT, format!("field \"{name}\": the byte limit is out of range")))?,
    })
}

/// The shape of a JSON value: the name of a kind, or `optional`, `list` or
/// `record` with its parts.
fn node(raw: &Val, depth: usize) -> Res<Node> {
    const AT: &str = "decode_shape";
    if depth > MAX_DEPTH {
        return Err(Error::new(AT, "the type of a JSON field is nested too deeply"));
    }
    let (name, rest) = variant(raw, AT)?;
    Ok(match name {
        "bool" => Node::Bool,
        "int" => Node::Int,
        "float" => Node::Float,
        "text" => Node::Text,
        "date" => Node::Date,
        "timeofday" => Node::TimeOfDay,
        "duration" => Node::Duration,
        "time" => Node::Time,
        "uuid" => Node::Uuid,
        "decimal" => Node::Decimal,
        "optional" => Node::Optional(Box::new(node(&parts(rest, 1, AT)?[0], depth + 1)?)),
        "list" => Node::List(Box::new(node(&parts(rest, 1, AT)?[0], depth + 1)?)),
        "record" => {
            let mut members = Vec::new();
            for member in list(&parts(rest, 1, AT)?[0], AT)? {
                let pair = fields(member, 2, AT)?;
                members.push((text(&pair[0], AT)?.into(), node(&pair[1], depth + 1)?));
            }
            Node::Record(members)
        }
        other => return Err(Error::new(AT, format!("unknown shape \"{other}\""))),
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

pub(crate) fn kind(name: &str) -> Res<Kind> {
    Ok(match name {
        "bool" => Kind::Bool,
        "int" => Kind::Int,
        "float" => Kind::Float,
        "text" => Kind::Text,
        "date" => Kind::Date,
        "timeofday" => Kind::TimeOfDay,
        "duration" => Kind::Duration,
        "time" => Kind::Time,
        "uuid" => Kind::Uuid,
        "decimal" => Kind::Decimal,
        "json" => Kind::Json,
        "bytes" => Kind::Bytes,
        other => {
            return Err(Error::new(
                "decode_field",
                format!("unknown kind \"{other}\"; write one of bool, int, float, text, date, time, timeofday, duration, uuid, decimal, json, bytes"),
            ));
        }
    })
}

fn made(name: &str) -> Res<Made> {
    Ok(match name {
        "key" => Made::Key,
        "now" => Made::Now,
        "version" => Made::Version,
        "sorted" => Made::Sorted,
        other => {
            return Err(Error::new(
                "decode_field",
                format!("unknown made \"{other}\"; write key, now, version or sorted"),
            ));
        }
    })
}
