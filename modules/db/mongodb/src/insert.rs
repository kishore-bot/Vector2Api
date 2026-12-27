//! `add`: one row or many in one command. Every field of the model is stored, an
//! empty one as null, as 1.0.0 stored it.

use std::sync::Arc;

use mongodb::bson::oid::ObjectId;
use mongodb::bson::raw::{RawBsonRef, RawDocumentBuf};
use mongodb::bson::{Bson, Document, doc};
use mongodb::options::ReturnDocument;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Kind, Made, Model};
use v2_db::op::{Owned, Put, Slot};

use crate::compile::Compiler;
use crate::fault::fault;
use crate::fill;
use crate::io::Link;
use crate::refs::{self, Check};
use crate::rows::{Columns, MongoRows};
use crate::spec::{COUNTERS, Coll, Key, columns, field, one, words_field};
use crate::{clock, value, words};

#[derive(Debug)]
struct Column {
    key: Key,
    slot: Option<Slot>,
    /// The module makes the key when there is no value.
    make: bool,
    words: Option<Box<str>>,
    /// The database clock writes it, plus the seconds in the slot.
    clock: Option<Option<Slot>>,
}

#[derive(Debug)]
pub(crate) struct Insert {
    coll: Coll,
    counters: Coll,
    columns: Vec<Column>,
    checks: Vec<Check>,
    give: Columns,
    /// The projection of `give`, for an add that the clock takes part in.
    wanted: Option<Document>,
    many: bool,
}

pub(crate) fn prepare(
    compiler: &mut Compiler<'_>,
    model: &Model,
    values: &[(FieldId, Put)],
    owned: &[Owned],
    give: &[FieldId],
    many: bool,
) -> Result<Insert, String> {
    let written = v2_db::compile::slots_of(values);
    let mut clocks = Vec::new();
    for (id, put) in values {
        match put {
            Put::Slot(_) => {}
            Put::Clock(plus) if !many => clocks.push((*id, *plus)),
            _ => return Err("a new row takes values or the database clock, not columns".into()),
        }
    }
    let mut stored = Vec::with_capacity(model.fields.len());
    for (index, found) in model.fields.iter().enumerate() {
        let id = FieldId(u16::try_from(index).map_err(|_| "too many fields")?);
        let slot = written.iter().find(|(field, _)| *field == id).map(|(_, slot)| *slot);
        let make = found.made == Some(Made::Key);
        if make && !matches!(found.kind, Kind::Int | Kind::Uuid) {
            return Err(format!("{}.{}: a made key must be int or uuid", model.name, found.name));
        }
        let clock = clocks.iter().find(|(field, _)| *field == id).map(|(_, plus)| *plus);
        if slot.is_none() && clock.is_none() && !make && !found.nullable {
            return Err(format!(
                "a new {} needs a value for {}: give it, or give the field a default",
                model.name, found.name
            ));
        }
        stored.push(Column {
            key: Key::of(found),
            slot,
            make,
            words: found.searchable.then(|| words_field(&found.name)),
            clock,
        });
    }
    for (id, _) in values {
        field(model, *id)?;
    }
    let checks = refs::prepare(compiler, model, &written, owned, many)?;
    let give = columns(model, give)?;
    let wanted = (!clocks.is_empty()).then(|| give.projection());
    Ok(Insert {
        coll: Coll::new(&model.table),
        counters: Coll::new(COUNTERS),
        columns: stored,
        checks,
        give,
        wanted,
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

    /// The links of the new row: looked up and locked.
    pub(crate) async fn check(&self, link: &mut Link<'_>, values: &[Datum], subs: &[Vec<Bson>]) -> Result<(), Fault> {
        refs::check(link, &self.checks, values, subs).await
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

/// One row that the database clock takes part in. `insert` cannot say `$$NOW`, so
/// the row is an upsert of a new `_id` with a pipeline, which gives it back.
async fn with_clock(
    link: &mut Link<'_>,
    plan: &Insert,
    values: &[Datum],
    document: Document,
    wanted: &Document,
) -> Result<MongoRows, Fault> {
    let clocks = plan
        .columns
        .iter()
        .filter_map(|column| column.clock.map(|plus| (&*column.key.name, plus)));
    let stage = clock_stage(document, clocks, values)?;
    let coll = plan.coll.get(link.db);
    let filter = doc! { "_id": ObjectId::new() };
    let row = link.add_one(coll, filter, vec![stage], wanted.clone()).await?;
    Ok(MongoRows::documents(vec![row], Arc::clone(&plan.give)))
}

/// The `$set` stage of a new row: every value as it is, so that a text such as
/// `"$n"` stays a text, and the clock fields from the database.
fn clock_stage<'a>(
    document: Document,
    clocks: impl Iterator<Item = (&'a str, Option<Slot>)>,
    values: &[Datum],
) -> Result<Document, Fault> {
    let mut stage = Document::new();
    for (name, stored) in document {
        stage.insert(name, one("$literal", stored));
    }
    for (name, plus) in clocks {
        stage.insert(name, clock::expression(values, plus)?);
    }
    Ok(one("$set", stage))
}

/// The words of a searchable field, as the text index reads them.
pub(crate) fn words_of(value: &Datum) -> Bson {
    match value {
        Datum::Text(text) => Bson::String(words::words(text).join(" ")),
        _ => Bson::Null,
    }
}

pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &Insert,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    let rows = plan.rows(values)?;
    plan.check(link, values, subs).await?;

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
        for column in plan.columns.iter().filter(|column| column.clock.is_none()) {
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
        if let Some(wanted) = &plan.wanted {
            return with_clock(link, plan, values, document, wanted).await;
        }
        documents.push(
            RawDocumentBuf::try_from(document).map_err(|_| Fault::Form("a row cannot be stored".into()))?,
        );
    }
    link.insert(plan.coll.get(link.db), &documents).await?;
    Ok(MongoRows::documents(documents, Arc::clone(&plan.give)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_row_with_the_clock_is_a_set_stage() {
        let document = doc! { "id": 1_i64, "name": "$n" };
        let clocks = [("at", None), ("until", Some(Slot(0)))];
        let stage = clock_stage(document, clocks.into_iter(), &[Datum::Int(30)]).expect("a stage");
        let wanted = doc! { "$set": {
            "id": { "$literal": 1_i64 },
            "name": { "$literal": "$n" },
            "at": "$$NOW",
            "until": { "$add": ["$$NOW", 30_000_i64] },
        } };
        assert_eq!(stage, wanted);
    }
}
