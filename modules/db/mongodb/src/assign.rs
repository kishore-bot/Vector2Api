//! The new values of a row, for `change`, `save`, `take` and `put`: plain `$set`
//! and `$inc` when they give the SQL answer, else one pipeline stage, which reads
//! every column before any is written.

use mongodb::bson::{Bson, Document, doc};
use mongodb::options::UpdateModifications;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::{FieldId, Kind, Model};
use v2_db::op::{Put as OpPut, Slot};
use v2_db::plan::Math;

use crate::insert::words_of;
use crate::spec::{Key, LOCK, key, one, words_field};
use crate::{clock, fill, value};

#[derive(Debug)]
enum Put {
    Slot(Slot),
    Column(Box<str>),
    /// The clock of the database, plus the seconds in the slot.
    Clock(Option<Slot>),
    Math { operator: &'static str, left: Box<Put>, right: Box<Put> },
}

#[derive(Debug)]
struct Set {
    key: Key,
    put: Put,
    words: Option<Box<str>>,
}

/// The assignments of one statement. With none, only the lock is counted up.
#[derive(Debug)]
pub(crate) struct Changes {
    sets: Vec<Set>,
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
        OpPut::Clock(plus) => Put::Clock(*plus),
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
            if !matches!(to.kind, Kind::Int | Kind::Float | Kind::Duration) {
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
        Put::Clock(plus) => clock::expression(values, *plus)?,
        Put::Math { operator, left, right } => {
            let math = one(operator, vec![expression(to, left, values)?, expression(to, right, values)?]);
            // An int that overflows becomes a double without an error; `$toLong` refuses it.
            // It refuses Infinity too, which a float would otherwise keep.
            Bson::Document(match to.kind {
                Kind::Int | Kind::Duration => one("$toLong", math),
                Kind::Float => finite(math),
                _ => math,
            })
        }
    })
}

fn finite(math: Document) -> Document {
    let small = doc! { "$lte": [{ "$abs": math.clone() }, f64::MAX] };
    doc! { "$cond": [small, math.clone(), { "$toLong": math }] }
}

/// `column = column + value` on a required whole number: `$inc` does it, and
/// answers an overflow with an error itself. A float past its range it would keep.
fn increment(set: &Set, values: &[Datum]) -> Result<Option<Bson>, Fault> {
    let Put::Math { operator, left, right } = &set.put else { return Ok(None) };
    let (Put::Column(column), Put::Slot(slot)) = (&**left, &**right) else {
        return Ok(None);
    };
    if *column != set.key.name || set.key.nullable || !matches!(set.key.kind, Kind::Int | Kind::Duration) {
        return Ok(None);
    }
    Ok(match (*operator, fill::slot(values, *slot)?) {
        ("$add", value @ (Datum::Int(_) | Datum::Duration(_))) => Some(value::bson(set.key.kind, value)?),
        ("$subtract", Datum::Int(number)) => match number.checked_neg() {
            Some(number) => Some(value::bson(set.key.kind, &Datum::Int(number))?),
            None => None,
        },
        ("$subtract", Datum::Duration(number)) => match number.checked_neg() {
            Some(number) => Some(value::bson(set.key.kind, &Datum::Duration(number))?),
            None => None,
        },
        _ => None,
    })
}

impl Changes {
    pub(crate) fn prepare(model: &Model, set: &[(FieldId, OpPut)]) -> Result<Self, String> {
        let mut sets = Vec::with_capacity(set.len());
        for (id, from) in set {
            let (to, words) = target(model, *id)?;
            let put = put(model, &to, from)?;
            if words.is_some() && !matches!(put, Put::Slot(_)) {
                return Err(format!("{}.{} is Searchable(), so set it from a value and not from a column", model.name, to.name));
            }
            sets.push(Set { key: to, put, words });
        }
        Ok(Self { sets })
    }

    /// The update of one run. It always counts the lock up, so that two changes of
    /// one row conflict even when the values stay the same.
    pub(crate) fn update(&self, values: &[Datum]) -> Result<UpdateModifications, Fault> {
        let mut set = Document::new();
        let mut inc = one(LOCK, 1);
        let mut classic = true;
        for item in &self.sets {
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
        for item in &self.sets {
            if let (Put::Slot(slot), Some(words)) = (&item.put, &item.words) {
                stage.insert(&**words, one("$literal", words_of(fill::slot(values, *slot)?)));
            }
            stage.insert(&*item.key.name, expression(&item.key, &item.put, values)?);
        }
        stage.insert(LOCK, doc! { "$add": [{ "$ifNull": [format!("${LOCK}"), 0] }, 1] });
        Ok(vec![one("$set", stage)].into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, kind: Kind, put: Put) -> Set {
        Set { key: Key { name: name.into(), kind, nullable: false }, put, words: None }
    }

    fn document(changes: &Changes, values: &[Datum]) -> Document {
        match changes.update(values).expect("an update") {
            UpdateModifications::Document(document) => document,
            UpdateModifications::Pipeline(stages) => doc! { "pipeline": stages },
            _ => panic!("another form"),
        }
    }

    #[test]
    fn a_put_without_set_only_counts_the_lock() {
        let changes = Changes { sets: Vec::new() };
        assert_eq!(document(&changes, &[]), doc! { "$inc": { LOCK: 1 } });
    }

    #[test]
    fn a_counter_adds_to_the_stored_value() {
        let sum = Put::Math {
            operator: "$add",
            left: Box::new(Put::Column("hits".into())),
            right: Box::new(Put::Slot(Slot(0))),
        };
        let changes = Changes { sets: vec![set("hits", Kind::Int, sum)] };
        let wanted = doc! { "$inc": { LOCK: 1, "hits": value::int(5) } };
        assert_eq!(document(&changes, &[Datum::Int(5)]), wanted);
    }

    #[test]
    fn the_clock_is_a_pipeline_with_the_database_time() {
        let changes = Changes { sets: vec![set("until", Kind::Time, Put::Clock(Some(Slot(0))))] };
        let found = document(&changes, &[Datum::Int(2)]);
        let stage = found.get_array("pipeline").expect("stages")[0].as_document().expect("a stage");
        let stage = stage.get_document("$set").expect("set");
        assert_eq!(stage.get_document("until").expect("until"), &doc! { "$add": ["$$NOW", 2_000_i64] });
    }
}
