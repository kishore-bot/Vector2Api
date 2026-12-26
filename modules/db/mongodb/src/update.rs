//! `change` and `save`: plain `$set` and `$inc` when they give the SQL answer,
//! else one pipeline stage, which reads every column before any is written.

use std::sync::Arc;

use mongodb::bson::{Bson, Document, doc};
use mongodb::options::UpdateModifications;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Kind, Model};
use v2_db::op::{Owned, Put as OpPut, Slot};
use v2_db::plan::Math;

use crate::compile::Compiler;
use crate::cond::Cond;
use crate::fill;
use crate::insert::words_of;
use crate::io::{Ask, Link};
use crate::refs::{self, Check};
use crate::rows::{Columns, MongoRows};
use crate::spec::{Coll, Key, LOCK, MAX_KEYS, key, one, projection, words_field};
use crate::value;

#[derive(Debug)]
enum Put {
    Slot(Slot),
    Column(Box<str>),
    Math { operator: &'static str, left: Box<Put>, right: Box<Put> },
}

#[derive(Debug)]
struct Set {
    key: Key,
    put: Put,
    words: Option<Box<str>>,
}

#[derive(Debug)]
pub(crate) struct Update {
    coll: Coll,
    pub filter: Cond,
    sets: Vec<Set>,
    checks: Vec<Check>,
    /// The columns that come back, with their projection.
    give: Option<(Columns, Document)>,
    key: Key,
}

/// The column that is written, and what writes it.
fn target(model: &Model, id: FieldId) -> Result<(Key, Option<Box<str>>), String> {
    let found = crate::spec::field(model, id)?;
    if id == model.key {
        return Err(format!("{}.{} is the key, and MongoDB rows that point to it would be lost; add a new row instead", model.name, found.name));
    }
    Ok((Key::of(found), found.searchable.then(|| words_field(&found.name))))
}

fn put(model: &Model, to: &Key, from: &OpPut) -> Result<Put, String> {
    Ok(match from {
        OpPut::Slot(slot) => Put::Slot(*slot),
        OpPut::Clock(_) => return Err(crate::prepare::NOT_MADE.into()),
        OpPut::Column(id) => {
            let column = key(model, *id)?;
            let fits = column.kind == to.kind || (to.kind == Kind::Float && column.kind == Kind::Int);
            if !fits {
                return Err(format!("{}.{} cannot be set from a field of another kind", model.name, to.name));
            }
            if column.nullable && !to.nullable {
                return Err(format!(
                    "{}.{} is required, and {} can be empty; set it from a required field",
                    model.name, to.name, column.name
                ));
            }
            Put::Column(column.name)
        }
        OpPut::Math { op, left, right } => {
            if !matches!(to.kind, Kind::Int | Kind::Float) {
                return Err(format!("{}.{}: arithmetic needs an int or float field", model.name, to.name));
            }
            let operator = match op {
                Math::Add => "$add",
                Math::Sub => "$subtract",
                Math::Mul => "$multiply",
            };
            Put::Math {
                operator,
                left: Box::new(put(model, to, left)?),
                right: Box::new(put(model, to, right)?),
            }
        }
    })
}

pub(crate) fn prepare(
    compiler: &mut Compiler<'_>,
    model: &Model,
    filter: &v2_db::op::Filter,
    set: &[(FieldId, OpPut)],
    owned: &[Owned],
    give: &[FieldId],
) -> Result<Update, String> {
    let filter = compiler.filter(model, filter)?;
    let mut sets = Vec::with_capacity(set.len());
    for (id, from) in set {
        let (to, words) = target(model, *id)?;
        let put = put(model, &to, from)?;
        if words.is_some() && !matches!(put, Put::Slot(_)) {
            return Err(format!("{}.{} is Searchable(), so set it from a value and not from a column", model.name, to.name));
        }
        sets.push(Set { key: to, put, words });
    }
    if sets.is_empty() {
        return Err("an update needs a field to set".into());
    }
    let checks = refs::prepare(compiler, model, &v2_db::compile::slots_of(set), owned, false)?;
    let give = if give.is_empty() {
        None
    } else {
        let columns: Vec<Key> = give.iter().map(|id| key(model, *id)).collect::<Result<_, _>>()?;
        let wanted = projection(columns.iter().map(|column| &*column.name));
        Some((columns.into(), wanted))
    };
    Ok(Update {
        coll: Coll::new(&model.table),
        filter,
        sets,
        checks,
        give,
        key: key(model, model.key)?,
    })
}

/// The value of a slot for this field; a required field takes no empty value.
pub(crate) fn stored(to: &Key, value: &Datum) -> Result<Bson, Fault> {
    if value.is_null() && !to.nullable {
        return Err(Fault::Form(format!("{} is required", to.name)));
    }
    value::bson(to.kind, value)
}

/// An expression of a pipeline. A value is `$literal`, so a text such as
/// `"$tenant"` stays a text.
fn expression(to: &Key, put: &Put, values: &[Datum]) -> Result<Bson, Fault> {
    Ok(match put {
        Put::Slot(slot) => Bson::Document(one("$literal", stored(to, fill::slot(values, *slot)?)?)),
        Put::Column(name) => Bson::String(format!("${name}")),
        Put::Math { operator, left, right } => {
            let math = one(operator, vec![expression(to, left, values)?, expression(to, right, values)?]);
            // An int that overflows becomes a double without an error; `$toLong` refuses it.
            Bson::Document(if to.kind == Kind::Int { one("$toLong", math) } else { math })
        }
    })
}

/// `column = column + value` on a required number: `$inc` does it, and answers
/// an overflow with an error itself.
fn increment(set: &Set, values: &[Datum]) -> Result<Option<Bson>, Fault> {
    let Put::Math { operator, left, right } = &set.put else { return Ok(None) };
    let (Put::Column(column), Put::Slot(slot)) = (&**left, &**right) else {
        return Ok(None);
    };
    if *column != set.key.name || set.key.nullable || !matches!(set.key.kind, Kind::Int | Kind::Float) {
        return Ok(None);
    }
    Ok(match (*operator, fill::slot(values, *slot)?) {
        ("$add", value @ (Datum::Int(_) | Datum::Float(_))) => Some(value::bson(set.key.kind, value)?),
        ("$subtract", Datum::Int(number)) => match number.checked_neg() {
            Some(number) => Some(value::bson(set.key.kind, &Datum::Int(number))?),
            None => None,
        },
        ("$subtract", Datum::Float(number)) => Some(Bson::Double(-number)),
        _ => None,
    })
}

/// The update of one run. It always counts the lock up, so that two changes of
/// one row conflict even when the values stay the same.
fn change(plan: &Update, values: &[Datum]) -> Result<UpdateModifications, Fault> {
    let mut set = Document::new();
    let mut inc = one(LOCK, 1);
    let mut classic = true;
    for item in &plan.sets {
        if let Put::Slot(slot) = item.put {
            let value = fill::slot(values, slot)?;
            set.insert(&*item.key.name, stored(&item.key, value)?);
            if let Some(words) = &item.words {
                set.insert(&**words, words_of(value));
            }
        } else if let Some(by) = increment(item, values)? {
            inc.insert(&*item.key.name, by);
        } else {
            classic = false;
            break;
        }
    }
    if classic {
        let mut update = one("$inc", inc);
        if !set.is_empty() {
            update.insert("$set", set);
        }
        return Ok(update.into());
    }
    let mut stage = Document::new();
    for item in &plan.sets {
        if let (Put::Slot(slot), Some(words)) = (&item.put, &item.words) {
            stage.insert(&**words, one("$literal", words_of(fill::slot(values, *slot)?)));
        }
        stage.insert(&*item.key.name, expression(&item.key, &item.put, values)?);
    }
    stage.insert(LOCK, doc! { "$add": [{ "$ifNull": [format!("${LOCK}"), 0] }, 1] });
    Ok(vec![one("$set", stage)].into())
}

pub(crate) async fn run(
    link: &mut Link<'_>,
    plan: &Update,
    values: &[Datum],
    subs: &[Vec<Bson>],
) -> Result<MongoRows, Fault> {
    refs::check(link, &plan.checks, values).await?;
    let change = change(plan, values)?;
    let filter = fill::filter(&plan.filter, values, subs)?;
    let coll = plan.coll.get(link.db);
    let Some((columns, wanted)) = &plan.give else {
        return link.update(coll, filter, change).await.map(MongoRows::changed);
    };
    // The filter may not match after the change, so the keys are read first.
    let name = &*plan.key.name;
    let ask = Ask {
        projection: projection([name]),
        limit: Some(MAX_KEYS as i64 + 1),
        ..Ask::default()
    };
    let found = link.find(coll, filter, ask).await?;
    if found.len() > MAX_KEYS {
        return Err(Fault::Form(format!("more than {MAX_KEYS} rows to change")));
    }
    let mut keys = Vec::with_capacity(found.len());
    for document in &found {
        let raw = document
            .get(name)
            .ok()
            .flatten()
            .ok_or_else(|| Fault::Form("a stored row has no key".into()))?;
        keys.push(Bson::try_from(raw).map_err(|_| Fault::Form("a stored key is damaged".into()))?);
    }
    if keys.is_empty() {
        return Ok(MongoRows::documents(Vec::new(), Arc::clone(columns)));
    }
    let picked = one(name, doc! { "$in": keys });
    link.update(coll, picked.clone(), change).await?;
    let ask = Ask { projection: wanted.clone(), ..Ask::default() };
    let documents = link.find(coll, picked, ask).await?;
    Ok(MongoRows::documents(documents, Arc::clone(columns)))
}
