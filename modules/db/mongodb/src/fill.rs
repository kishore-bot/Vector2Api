//! A `Cond` and the values of a run make one MongoDB filter. The rules of SQL
//! hold: an empty value matches nothing in a comparison, also under `not`.

use mongodb::bson::{Bson, Document, doc};
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;
use v2_db::op::Slot;

use crate::cond::{Cmp, Cond};
use crate::spec::{Key, one};
use crate::{clock, decimal, value, words};

/// What a condition comes to with these values.
enum Part {
    Always,
    Never,
    Is(Document),
}

pub(crate) fn slot(values: &[Datum], slot: Slot) -> Result<&Datum, Fault> {
    values
        .get(usize::from(slot.0))
        .ok_or_else(|| Fault::Broken(format!("slot {} is not filled", slot.0)))
}

/// The items of a slot that holds a list; None when it is empty.
pub(crate) fn items(values: &[Datum], at: Slot) -> Result<Option<&[Datum]>, Fault> {
    match slot(values, at)? {
        Datum::Null => Ok(None),
        Datum::List(items) => Ok(Some(items)),
        _ => Err(Fault::Form("a list of values is needed here".into())),
    }
}

/// The filter of MongoDB. `subs` holds the values of each subquery.
pub(crate) fn filter(cond: &Cond, values: &[Datum], subs: &[Vec<Bson>]) -> Result<Document, Fault> {
    Ok(match part(cond, values, subs)? {
        Part::Always => Document::new(),
        Part::Never => never(),
        Part::Is(document) => document,
    })
}

/// A filter that no row matches.
pub(crate) fn never() -> Document {
    doc! { "_id": { "$in": [] } }
}

/// `name` equals the value; an empty value asks for an empty field.
pub(crate) fn equal(key: &Key, value: &Datum) -> Result<Document, Fault> {
    Ok(match (key.kind, value) {
        (_, Datum::Null) => one(&key.name, doc! { "$eq": null }),
        (Kind::Decimal, value) => one(&key.name, doc! { "$in": decimal_forms(value)?.to_vec() }),
        (kind, value) => one(&key.name, one("$eq", value::bson(kind, value)?)),
    })
}

/// `name` is filled and is not the value.
fn differs(key: &Key, value: &Datum) -> Result<Document, Fault> {
    let mut not = if key.kind == Kind::Decimal {
        decimal_forms(value)?.to_vec()
    } else {
        vec![value::bson(key.kind, value)?]
    };
    not.push(Bson::Null);
    Ok(one(&key.name, doc! { "$nin": not }))
}

fn decimal_forms(value: &Datum) -> Result<[Bson; 2], Fault> {
    match value {
        Datum::Text(text) => decimal::forms(text),
        Datum::Int(number) => decimal::forms(&number.to_string()),
        Datum::Float(number) => decimal::forms(&number.to_string()),
        _ => Err(Fault::Form("a decimal is needed here".into())),
    }
}

/// `name` is one of the values, or (negated) filled and none of them, as SQL's
/// `IN` and `NOT IN` answer with empty values in the list.
fn among(key: &Key, list: Vec<Bson>, negated: bool) -> Part {
    let has_empty = list.contains(&Bson::Null);
    let any = list.is_empty();
    let mut list: Vec<Bson> = list.into_iter().filter(|item| *item != Bson::Null).collect();
    match negated {
        false if list.is_empty() => Part::Never,
        false => Part::Is(one(&key.name, doc! { "$in": list })),
        true if any => Part::Always,
        true if has_empty => Part::Never,
        true => {
            list.push(Bson::Null);
            Part::Is(one(&key.name, doc! { "$nin": list }))
        }
    }
}

/// The values of a list in the form of the field; decimals with their old form.
pub(crate) fn listed(kind: Kind, items: &[Datum]) -> Result<Vec<Bson>, Fault> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if kind == Kind::Decimal && !item.is_null() {
            out.extend(decimal_forms(item)?);
        } else {
            out.push(value::bson(kind, item)?);
        }
    }
    Ok(out)
}

fn compare(key: &Key, cmp: Cmp, value: &Datum) -> Result<Part, Fault> {
    // `$eq: null` and `$lte: null` would match empty fields; SQL matches none.
    if value.is_null() {
        return Ok(Part::Never);
    }
    let operator = match cmp {
        Cmp::Equal => return Ok(Part::Is(equal(key, value)?)),
        Cmp::NotEqual => return Ok(Part::Is(differs(key, value)?)),
        Cmp::Less => "$lt",
        Cmp::LessEqual => "$lte",
        Cmp::Greater => "$gt",
        Cmp::GreaterEqual => "$gte",
    };
    Ok(Part::Is(one(&key.name, one(operator, value::bson(key.kind, value)?))))
}

fn part(cond: &Cond, values: &[Datum], subs: &[Vec<Bson>]) -> Result<Part, Fault> {
    Ok(match cond {
        Cond::All(list) => join(list, values, subs, true)?,
        Cond::Any(list) => join(list, values, subs, false)?,
        Cond::Compare { key, cmp, slot: at } => compare(key, *cmp, slot(values, *at)?)?,
        Cond::Same { key, equal: same, slot: at } => {
            let value = slot(values, *at)?;
            Part::Is(match (same, value.is_null()) {
                (true, _) => equal(key, value)?,
                (false, true) => one(&key.name, doc! { "$ne": null }),
                (false, false) => differs(key, value)?,
            })
        }
        Cond::Null { name, empty: true } => Part::Is(one(name, doc! { "$eq": null })),
        Cond::Null { name, empty: false } => Part::Is(one(name, doc! { "$ne": null })),
        Cond::Clock { name, cmp, plus } => {
            let operator = match cmp {
                Cmp::Equal => "$eq",
                Cmp::NotEqual => "$ne",
                Cmp::Less => "$lt",
                Cmp::LessEqual => "$lte",
                Cmp::Greater => "$gt",
                Cmp::GreaterEqual => "$gte",
            };
            let now = clock::expression(values, *plus)?;
            // Under `$expr` an empty value is below every time, so it is left out
            // by hand, as SQL leaves it out.
            let mut filled = one(name, doc! { "$ne": null });
            filled.insert("$expr", one(operator, vec![Bson::String(format!("${name}")), now]));
            Part::Is(filled)
        }
        Cond::In { key, negated, slot: at } => match items(values, *at)? {
            // `col = ANY(NULL)` is unknown, so it matches nothing either way.
            None => Part::Never,
            Some(list) => among(key, listed(key.kind, list)?, *negated),
        },
        Cond::InSub { key, negated, sub } => {
            let found = subs.get(*sub).ok_or_else(|| Fault::Broken("a subquery did not run".into()))?;
            // Under `not`, one empty value of the inner rows must not take every
            // row away (see `Filter::Not`).
            let found = found.iter().filter(|item| !negated || **item != Bson::Null).cloned().collect();
            among(key, found, *negated)
        }
        Cond::Text { name, start, fold, negated, slot: at } => match slot(values, *at)? {
            Datum::Null => Part::Never,
            Datum::Text(text) => {
                let mut pattern = doc! { "$regex": words::pattern(text, *start)? };
                if *fold {
                    pattern.insert("$options", "i");
                }
                Part::Is(if *negated {
                    doc! { "$nor": [one(name, pattern), one(name, doc! { "$eq": null })] }
                } else {
                    one(name, pattern)
                })
            }
            _ => return Err(Fault::Form("a text is needed here".into())),
        },
        Cond::Search { name, slot: at } => match slot(values, *at)? {
            Datum::Null => Part::Never,
            Datum::Text(text) => search(name, &words::words(text)),
            _ => return Err(Fault::Form("a text is needed here".into())),
        },
    })
}

/// Every word is in the text. The text index finds, the patterns make it exact.
fn search(name: &str, wanted: &[String]) -> Part {
    if wanted.is_empty() {
        return Part::Never;
    }
    let quoted: Vec<String> = wanted.iter().map(|word| format!("\"{word}\"")).collect();
    let mut all = vec![doc! { "$text": { "$search": quoted.join(" "), "$language": "none" } }];
    all.extend(wanted.iter().map(|word| one(name, doc! { "$regex": words::whole(word), "$options": "i" })));
    Part::Is(doc! { "$and": all })
}

/// `and` (all) or `or`. An empty `and` is true, an empty `or` is false; MongoDB
/// refuses an empty list in both.
fn join(list: &[Cond], values: &[Datum], subs: &[Vec<Bson>], all: bool) -> Result<Part, Fault> {
    let mut parts = Vec::with_capacity(list.len());
    let mut decided = false;
    for item in list {
        match part(item, values, subs)? {
            Part::Is(document) => parts.push(document),
            Part::Always if !all => decided = true,
            Part::Never if all => decided = true,
            Part::Always | Part::Never => {}
        }
    }
    Ok(match (decided, parts.len(), all) {
        (true, _, true) | (false, 0, false) => Part::Never,
        (true, _, false) | (false, 0, true) => Part::Always,
        (false, 1, _) => parts.pop().map_or(Part::Never, Part::Is),
        (false, _, true) => Part::Is(doc! { "$and": parts }),
        (false, _, false) => Part::Is(doc! { "$or": parts }),
    })
}
