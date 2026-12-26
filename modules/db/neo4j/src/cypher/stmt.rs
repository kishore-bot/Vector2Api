//! One Cypher statement as it is prepared: its text, the parameters it reads and
//! the columns it returns. Values never go into the text: a slot is a parameter
//! named after the slot and its encoding.

use std::sync::Arc;

use neo4rs::Query;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{Catalog, Field, FieldId, Kind, Model, ModelId};
use v2_db::op::Slot;

use crate::value::encode::{Enc, encode};
use crate::cypher::names::{quote, sort_of};

/// A returned column (`c0`, `c1`, ... in the text) and the kind of its values.
#[derive(Debug)]
pub struct Col {
    pub name: Box<str>,
    pub kind: Kind,
}

/// A parameter that is filled from a slot of the operation.
#[derive(Debug)]
pub struct Param {
    pub name: Box<str>,
    pub slot: u16,
    pub enc: Enc,
}

/// One statement. Parameters that the driver makes while it runs (ids, rows) are
/// not listed: the run adds them to the query.
#[derive(Debug)]
pub struct Stmt {
    pub text: String,
    pub params: Vec<Param>,
    pub cols: Arc<[Col]>,
}

impl Stmt {
    /// The statement with the values of this run bound.
    ///
    /// # Errors
    /// A value does not have the form of its kind, or a slot is missing.
    pub fn query(&self, values: &[Datum]) -> Result<Query, Fault> {
        let mut query = Query::new(self.text.clone());
        for param in &self.params {
            let datum = slot_value(values, param.slot)?;
            query = query.param(&param.name, encode(param.enc, datum)?);
        }
        Ok(query)
    }
}

/// The value of a slot.
///
/// # Errors
/// The run came without this slot.
pub fn slot_value(values: &[Datum], slot: u16) -> Result<&Datum, Fault> {
    values
        .get(usize::from(slot))
        .ok_or_else(|| Fault::Broken(format!("the value of slot {slot} is missing")))
}

/// Builds the text of one statement. It records every slot it writes.
pub struct Ctx<'a> {
    pub catalog: &'a Catalog,
    params: Vec<Param>,
    aliases: u32,
}

impl<'a> Ctx<'a> {
    #[must_use]
    pub fn new(catalog: &'a Catalog) -> Self {
        Self { catalog, params: Vec::new(), aliases: 0 }
    }

    /// A fresh variable name, different in the whole statement.
    pub fn var(&mut self) -> String {
        self.aliases += 1;
        format!("v{}", self.aliases)
    }

    /// The model of an id.
    ///
    /// # Errors
    /// The id is not in the catalog.
    pub fn model(&self, id: ModelId) -> Result<&'a Model, String> {
        model_at(self.catalog, id)
    }

    /// A slot as a parameter in one encoding.
    pub fn slot(&mut self, slot: Slot, enc: Enc) -> String {
        let name = format!("s{}_{}", slot.0, tag(enc));
        if !self.params.iter().any(|param| *param.name == *name) {
            self.params.push(Param { name: name.as_str().into(), slot: slot.0, enc });
        }
        format!("${name}")
    }

    /// Ends the statement with its text and the kinds of its columns.
    #[must_use]
    pub fn finish(self, text: String, kinds: Vec<Kind>) -> Stmt {
        let cols = kinds
            .into_iter()
            .enumerate()
            .map(|(i, kind)| Col { name: format!("c{i}").into(), kind })
            .collect();
        Stmt { text, params: self.params, cols }
    }
}

/// The encoding part of a parameter name.
fn tag(enc: Enc) -> String {
    match enc {
        Enc::Value(kind) => format!("v{kind:?}").to_lowercase(),
        Enc::List(kind) => format!("l{kind:?}").to_lowercase(),
        Enc::Sort => "sort".into(),
        Enc::SortList => "sortl".into(),
        Enc::Words => "words".into(),
        Enc::Query => "query".into(),
    }
}

/// The model of an id.
///
/// # Errors
/// The id is not in the catalog.
pub fn model_at(catalog: &Catalog, id: ModelId) -> Result<&Model, String> {
    catalog
        .models
        .get(usize::from(id.0))
        .ok_or_else(|| format!("model {} is not in the catalog", id.0))
}

/// The field at `id` of `model`.
///
/// # Errors
/// The id is not in the model.
pub fn field_at(model: &Model, id: FieldId) -> Result<&Field, String> {
    model
        .fields
        .get(usize::from(id.0))
        .ok_or_else(|| format!("field {} is not in {}", id.0, model.name))
}

/// The property of the key of a model, quoted.
///
/// # Errors
/// The model has no such key field.
pub fn key_prop(model: &Model) -> Result<String, String> {
    Ok(quote(&field_at(model, model.key)?.name))
}

/// The property that a comparison and an order use for a field: a decimal's sort key.
#[must_use]
pub fn compare_prop(field: &Field) -> String {
    if field.kind == Kind::Decimal {
        quote(&sort_of(&field.name))
    } else {
        quote(&field.name)
    }
}

/// The encoding of a value that is compared with `field`.
#[must_use]
pub fn compare_enc(field: &Field) -> Enc {
    if field.kind == Kind::Decimal { Enc::Sort } else { Enc::Value(field.kind) }
}
