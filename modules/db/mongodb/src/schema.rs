//! The indexes that the models want, as the migration of SQL makes them: the
//! tenant leads every index and unique rule that is not across tenants.

use mongodb::bson::{Document, doc};
use v2_db::model::{Kind, Model, Unique};
use v2_db::names::constraint;

use crate::spec::{one, words_field};

#[derive(Debug)]
pub(crate) struct Index {
    pub name: String,
    pub keys: Document,
    pub unique: bool,
    /// SQL lets many rows have an empty value in a unique rule; so does this.
    pub partial: Option<Document>,
    /// The field of a text index.
    pub words: Option<Box<str>>,
}

fn name_of(model: &Model, id: v2_db::model::FieldId) -> &str {
    model.fields.get(usize::from(id.0)).map_or("", |field| &*field.name)
}

/// The tenant column first, once, then the other columns.
fn lead<'a>(model: &'a Model, columns: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::with_capacity(columns.len() + 1);
    if let Some(tenant) = model.tenant {
        out.push(name_of(model, tenant));
    }
    for column in columns {
        if !out.contains(column) {
            out.push(column);
        }
    }
    out
}

fn unique_columns<'a>(model: &'a Model, unique: &Unique) -> (Vec<&'a str>, Vec<&'a str>) {
    let fields: Vec<&str> = unique.fields.iter().map(|id| name_of(model, *id)).collect();
    let columns = if unique.across_tenants { fields.clone() } else { lead(model, &fields) };
    (fields, columns)
}

fn ascending(columns: &[&str]) -> Document {
    let mut keys = Document::new();
    for column in columns {
        keys.insert(*column, 1);
    }
    keys
}

/// The rows that a unique index holds: those with a value in every nullable field.
fn filled(model: &Model, columns: &[&str]) -> Result<Option<Document>, String> {
    let mut only = Document::new();
    for field in model.fields.iter().filter(|field| field.nullable && columns.contains(&&*field.name)) {
        let stored = match field.kind {
            Kind::Bool => "bool",
            Kind::Int | Kind::Float | Kind::Duration => "number",
            Kind::Text | Kind::Uuid | Kind::TimeOfDay => "string",
            Kind::Date | Kind::Time => "date",
            Kind::Decimal => "decimal",
            Kind::Json => return Err(format!("{}.{} is JSON and cannot be unique", model.name, field.name)),
            Kind::Bytes => return Err(format!("{}.{} is bytes and cannot be unique", model.name, field.name)),
        };
        only.insert(&*field.name, doc! { "$type": stored });
    }
    Ok((!only.is_empty()).then_some(only))
}

/// Every index of one model. Two with the same keys are one.
pub(crate) fn indexes(model: &Model) -> Result<Vec<Index>, String> {
    crate::compile::usable(model)?;
    crate::compile::one_searchable(model)?;
    let table = &*model.table;
    let mut out: Vec<Index> = Vec::new();
    let mut add = |index: Index| {
        if !out.iter().any(|known| known.keys == index.keys) {
            out.push(index);
        }
    };
    let plain = |name: String, keys: Document| Index { name, keys, unique: false, partial: None, words: None };

    let key = name_of(model, model.key);
    add(Index { unique: true, ..plain(constraint(table, &[key], "pkey"), ascending(&[key])) });
    let mut firsts = Vec::new();
    for unique in &model.unique {
        let (_, columns) = unique_columns(model, unique);
        add(Index {
            unique: true,
            partial: filled(model, &columns)?,
            ..plain(constraint(table, &columns, "key"), ascending(&columns))
        });
        firsts.extend(columns.first().copied());
    }
    for ids in &model.index {
        let fields: Vec<&str> = ids.iter().map(|id| name_of(model, *id)).collect();
        let columns = lead(model, &fields);
        firsts.extend(columns.first().copied());
        add(plain(constraint(table, &columns, "idx"), ascending(&columns)));
    }
    // A delete looks for the rows that point to a row by the link alone.
    for field in model.fields.iter().filter(|field| field.refers.is_some()) {
        let column = &*field.name;
        if !firsts.contains(&column) {
            add(plain(constraint(table, &[column], "idx"), ascending(&[column])));
        }
    }
    if let Some(tenant) = model.tenant {
        let column = name_of(model, tenant);
        add(plain(constraint(table, &[column], "idx"), ascending(&[column])));
    }
    for field in model.fields.iter().filter(|field| field.searchable) {
        let words = words_field(&field.name);
        add(Index {
            words: Some(words.clone()),
            ..plain(constraint(table, &[&field.name], "search"), one(&words, "text"))
        });
    }
    Ok(out)
}

/// MongoDB's default name of an index, which 1.0.0 used: `a_1_b_1`.
fn old_name(columns: &[&str]) -> String {
    columns.iter().map(|column| format!("{column}_1")).collect::<Vec<_>>().join("_")
}

/// The names that a duplicate of an old index gives, with the rule that the core
/// knows. 1.0.0 did not put the tenant in front.
pub(crate) fn renames(model: &Model) -> Vec<(String, String)> {
    let table = &*model.table;
    let key = name_of(model, model.key);
    let mut out = vec![(old_name(&[key]), constraint(table, &[key], "pkey"))];
    for unique in &model.unique {
        let (fields, columns) = unique_columns(model, unique);
        let rule = constraint(table, &columns, "key");
        out.push((old_name(&fields), rule.clone()));
        if fields != columns {
            out.push((old_name(&columns), rule));
        }
    }
    out
}
