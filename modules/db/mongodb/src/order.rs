//! The order with empty values, and the rows after a cursor. An empty value is
//! the largest, as for every database here; MongoDB has it as the smallest, so
//! a nullable field gets a computed "is empty" key in front of it.

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::op::Slot;

use crate::fill;
use crate::spec::{Key, OWN, one};
use crate::value;

#[derive(Debug)]
pub(crate) enum Sorting {
    /// No nullable field: a find with a sort, which can use an index.
    Plain(Option<Document>),
    /// `$addFields` of the flags, then this sort.
    Computed { flags: Document, sort: Document },
}

/// One order field of a page with the slot of its cursor value.
#[derive(Debug)]
pub(crate) struct After {
    pub key: Key,
    pub down: bool,
    pub slot: Slot,
}

/// 1 when the expression is empty, else 0.
pub(crate) fn empty_flag(expression: impl Into<Bson>) -> Document {
    let expression: Bson = expression.into();
    doc! { "$cond": [{ "$eq": [{ "$ifNull": [expression, null] }, null] }, 1, 0] }
}

pub(crate) fn sorting(keys: &[(Key, bool)]) -> Sorting {
    let mut sort = Document::new();
    let mut flags = Document::new();
    for (index, (key, down)) in keys.iter().enumerate() {
        let direction = if *down { -1 } else { 1 };
        if key.nullable {
            let flag = format!("{OWN}empty{index}");
            flags.insert(flag.clone(), empty_flag(format!("${}", key.name)));
            sort.insert(flag, direction);
        }
        sort.insert(&*key.name, direction);
    }
    if flags.is_empty() {
        Sorting::Plain((!sort.is_empty()).then_some(sort))
    } else {
        Sorting::Computed { flags, sort }
    }
}

/// Rows that come after the value on this one field; None when there are none.
fn beyond(item: &After, value: &Datum) -> Result<Option<Document>, Fault> {
    let name = &*item.key.name;
    if value.is_null() {
        // Nothing comes after the largest value; going down, every filled one does.
        return Ok(item.down.then(|| one(name, doc! { "$ne": null })));
    }
    let bound = value::bson(item.key.kind, value)?;
    Ok(Some(if item.down {
        one(name, doc! { "$lt": bound })
    } else if item.key.nullable {
        doc! { "$or": [one(name, doc! { "$gt": bound }), one(name, doc! { "$eq": null })] }
    } else {
        one(name, doc! { "$gt": bound })
    }))
}

/// The condition of a later page; None for the first one, whose key is empty.
pub(crate) fn after(items: &[After], values: &[Datum]) -> Result<Option<Document>, Fault> {
    let Some(last) = items.last() else { return Ok(None) };
    if fill::slot(values, last.slot)?.is_null() {
        return Ok(None);
    }
    let mut branches = Vec::with_capacity(items.len());
    for (place, item) in items.iter().enumerate() {
        let Some(beyond) = beyond(item, fill::slot(values, item.slot)?)? else {
            continue;
        };
        let mut all = Vec::with_capacity(place + 1);
        for earlier in &items[..place] {
            all.push(fill::equal(&earlier.key, fill::slot(values, earlier.slot)?)?);
        }
        all.push(beyond);
        branches.push(doc! { "$and": all });
    }
    Ok(Some(if branches.is_empty() { fill::never() } else { doc! { "$or": branches } }))
}
