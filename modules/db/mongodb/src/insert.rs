//! `add`: one row or many in one command. Every field of the model is stored, an
//! empty one as null, as 1.0.0 stored it.

use std::sync::Arc;

use mongodb::bson::raw::{RawBsonRef, RawDocumentBuf};
use mongodb::bson::{Bson, Document, doc};
use mongodb::options::ReturnDocument;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Kind, Made, Model};
use v2_db::op::{Owned, Slot};

use crate::compile::Compiler;
use crate::fault::fault;
use crate::fill;
use crate::io::Link;
use crate::refs::{self, Check};
use crate::rows::{Columns, MongoRows};
use crate::spec::{COUNTERS, Coll, Key, field, key, words_field};
use crate::{value, words};

#[derive(Debug)]
struct Column {
    key: Key,
    slot: Option<Slot>,
    /// The module makes the key when there is no value.
    make: bool,
    words: Option<Box<str>>,
}

#[derive(Debug)]
pub(crate) struct Insert {
    coll: Coll,
    counters: Coll,
    columns: Vec<Column>,
    checks: Vec<Check>,
    give: Columns,
    many: bool,
}

pub(crate) fn prepare(
    compiler: &mut Compiler<'_>,
    model: &Model,
    written: &[(FieldId, Slot)],
    owned: &[Owned],
    give: &[FieldId],
    many: bool,
) -> Result<Insert, String> {
    let mut columns = Vec::with_capacity(model.fields.len());
    for (index, found) in model.fields.iter().enumerate() {
        let id = FieldId(u16::try_from(index).map_err(|_| "too many fields")?);
        let slot = written.iter().find(|(field, _)| *field == id).map(|(_, slot)| *slot);
        let make = found.made == Some(Made::Key);
        if make && !matches!(found.kind, Kind::Int | Kind::Uuid) {
            return Err(format!("{}.{}: a made key must be int or uuid", model.name, found.name));
        }
        if slot.is_none() && !make && !found.nullable {
            return Err(format!(
                "a new {} needs a value for {}: give it, or give the field a default",
                model.name, found.name
            ));
        }
        columns.push(Column {
            key: Key::of(found),
            slot,
            make,
            words: found.searchable.then(|| words_field(&found.name)),
        });
    }
    for (id, _) in written {
        field(model, *id)?;
    }
    let checks = refs::prepare(compiler, model, written, owned, many)?;
    let give = give.iter().map(|id| key(model, *id)).collect::<Result<Vec<_>, _>>()?;
    Ok(Insert {
        coll: Coll::new(&model.table),
        counters: Coll::new(COUNTERS),
        columns,
        checks,
        give: give.into(),
        many,
    })
}

impl Insert {
    /// The value of a column in row `row`; None when the statement has none.
    fn value<'a>(&self, column: &Column, values: &'a [Datum], row: usize) -> Result<Option<&'a Datum>, Fault> {
        let Some(slot) = column.slot else { return Ok(None) };
        if !self.many {
            return fill::slot(values, slot).map(Some);
        }
        fill::items(values, slot)?
            .and_then(|list| list.get(row))
            .map(Some)
            .ok_or_else(|| Fault::Broken("the lists of one add differ in length".into()))
    }

    fn rows(&self, values: &[Datum]) -> Result<usize, Fault> {
        if !self.many {
            return Ok(1);
        }
        let Some(slot) = self.columns.iter().find_map(|column| column.slot) else {
            return Ok(0);
        };
        Ok(fill::items(values, slot)?.map_or(0, <[Datum]>::len))
    }

    /// The next `count` numbers of the int key. The counter stands outside the
    /// transaction, so a rolled back add leaves a gap, and adds do not conflict.
    async fn numbers(&self, link: &Link<'_>, count: i64) -> Result<i64, Fault> {
        let found = self
            .counters
            .get(link.db)
            .find_one_and_update(doc! { "_id": &*self.coll.name }, doc! { "$inc": { "seq": count } })
            .upsert(true)
            .return_document(ReturnDocument::After)
            .await
            .map_err(|e| fault(&e))?
            .ok_or_else(|| Fault::Broken("the key counter gave no number".into()))?;
        let last = match found.get("seq") {
            Ok(Some(RawBsonRef::Int32(number))) => i64::from(number),
            Ok(Some(RawBsonRef::Int64(number))) => number,
            _ => return Err(Fault::Form("the key counter is not a whole number".into())),
        };
        Ok(last - count + 1)
    }
}

/// The words of a searchable field, as the text index reads them.
pub(crate) fn words_of(value: &Datum) -> Bson {
    match value {
        Datum::Text(text) => Bson::String(words::words(text).join(" ")),
        _ => Bson::Null,
    }
}

pub(crate) async fn run(link: &mut Link<'_>, plan: &Insert, values: &[Datum]) -> Result<MongoRows, Fault> {
    let rows = plan.rows(values)?;
    refs::check(link, &plan.checks, values).await?;

    let mut missing = 0_i64;
    for column in plan.columns.iter().filter(|c| c.make && c.key.kind == Kind::Int) {
        for row in 0..rows {
            missing += i64::from(plan.value(column, values, row)?.is_none_or(Datum::is_null));
        }
    }
    let mut next = if missing > 0 { plan.numbers(link, missing).await? } else { 0 };

    let mut documents = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut document = Document::new();
        let mut searched = Vec::new();
        for column in &plan.columns {
            let name = &*column.key.name;
            let given = plan.value(column, values, row)?.filter(|value| !value.is_null());
            let stored = match given {
                Some(given) => value::bson(column.key.kind, given)?,
                None if column.make && column.key.kind == Kind::Int => {
                    next += 1;
                    value::int(next - 1)
                }
                None if column.make => Bson::String(uuid::Uuid::now_v7().to_string()),
                None if column.key.nullable => Bson::Null,
                None => return Err(Fault::Form(format!("{name} is required"))),
            };
            document.insert(name, stored);
            if let Some(words) = &column.words {
                searched.push((words, given.map_or(Bson::Null, words_of)));
            }
        }
        for (name, words) in searched {
            document.insert(&**name, words);
        }
        documents.push(
            RawDocumentBuf::try_from(document).map_err(|_| Fault::Form("a row cannot be stored".into()))?,
        );
    }
    link.insert(plan.coll.get(link.db), &documents).await?;
    Ok(MongoRows::documents(documents, Arc::clone(&plan.give)))
}
