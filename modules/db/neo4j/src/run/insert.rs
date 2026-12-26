//! Runs an add: the required values, the links, the key, then the create.

use neo4rs::{BoltList, BoltMap, BoltString, BoltType};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};

use crate::cypher::insert::{Insert, MadeKey, Required};
use crate::cypher::stmt::slot_value;
use crate::run::counter::Counters;
use crate::run::keys::uuid7;
use crate::run::links;
use crate::run::rows::NeoRows;
use crate::server::tx::NeoTx;
use crate::value::encode::{encode, integer, string};

pub(super) async fn one(
    tx: &mut NeoTx,
    counters: &Counters,
    plan: &Insert,
    values: &[Datum],
) -> Result<NeoRows, Fault> {
    for need in &plan.required {
        if slot_value(values, need.slot)?.is_null() {
            return Err(empty(need));
        }
    }
    let mut targets = Vec::with_capacity(plan.links.len());
    for link in &plan.links {
        targets.push(links::one(tx, link, values).await?);
    }
    let mut props = BoltMap::with_capacity(plan.writes.len() + 1);
    for written in &plan.writes {
        put(&mut props, &written.prop, encode(written.enc, slot_value(values, written.slot)?)?);
    }
    if let Some((key, how)) = &plan.made
        && !has(&props, key)
    {
        let made = match how {
            MadeKey::Counted => integer(counters.take(&plan.table, 1).await?),
            MadeKey::Uuid => string(&uuid7()?),
        };
        put(&mut props, key, made);
    }
    let mut query = plan.create.query(values)?.param("props", BoltType::Map(props));
    for (i, target) in targets.into_iter().enumerate() {
        query = query.param(&format!("tid{i}"), target);
    }
    let answer = NeoRows::new(tx.rows(query).await?, &plan.create);
    if answer.len() != 1 {
        return Err(Fault::Broken("the add did not give its row".into()));
    }
    Ok(answer)
}

pub(super) async fn many(
    tx: &mut NeoTx,
    counters: &Counters,
    plan: &Insert,
    values: &[Datum],
) -> Result<NeoRows, Fault> {
    let lists = plan
        .writes
        .iter()
        .map(|written| list(values, written.slot))
        .collect::<Result<Vec<_>, _>>()?;
    let count = lists.first().map_or(0, |list| list.len());
    if lists.iter().any(|list| list.len() != count) {
        return Err(Fault::Form("the lists of one add have different lengths".into()));
    }
    if count == 0 {
        return Ok(NeoRows::counted(0));
    }
    for need in &plan.required {
        if list(values, need.slot)?.iter().any(Datum::is_null) {
            return Err(empty(need));
        }
    }
    let mut targets = Vec::with_capacity(plan.links.len());
    for link in &plan.links {
        targets.push(links::many(tx, link, values).await?);
    }
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        let mut props = BoltMap::with_capacity(plan.writes.len() + 1);
        for (written, list) in plan.writes.iter().zip(&lists) {
            put(&mut props, &written.prop, encode(written.enc, &list[i])?);
        }
        rows.push(props);
    }
    if let Some((key, how)) = &plan.made {
        let missing = rows.iter().filter(|props| !has(props, key)).count();
        let mut next = match how {
            MadeKey::Counted if missing > 0 => counters.take(&plan.table, missing).await?,
            _ => 0,
        };
        for props in rows.iter_mut().filter(|props| !has(props, key)) {
            let made = match how {
                MadeKey::Counted => {
                    next += 1;
                    integer(next - 1)
                }
                MadeKey::Uuid => string(&uuid7()?),
            };
            put(props, key, made);
        }
    }
    let mut items = Vec::with_capacity(count);
    for (i, props) in rows.into_iter().enumerate() {
        let mut row = BoltMap::with_capacity(targets.len() + 2);
        put_keep(&mut row, "p", BoltType::Map(props));
        put_keep(&mut row, "i", integer(i64::try_from(i).unwrap_or(i64::MAX)));
        for (link, target) in targets.iter().enumerate() {
            put_keep(&mut row, &format!("l{link}"), target[i].clone());
        }
        items.push(BoltType::Map(row));
    }
    let query = plan.create.query(values)?.param("rows", BoltType::List(BoltList::from(items)));
    let answer = NeoRows::new(tx.rows(query).await?, &plan.create);
    if answer.len() != count {
        return Err(Fault::Broken("the add did not give all its rows".into()));
    }
    Ok(answer)
}

/// A property of a new node. A null is not stored: the property does not exist.
fn put(props: &mut BoltMap, name: &str, value: BoltType) {
    if !matches!(value, BoltType::Null(_)) {
        put_keep(props, name, value);
    }
}

fn put_keep(map: &mut BoltMap, name: &str, value: BoltType) {
    map.put(BoltString::from(name), value);
}

fn has(props: &BoltMap, name: &str) -> bool {
    props.value.contains_key(&BoltString::from(name))
}

fn list(values: &[Datum], slot: u16) -> Result<&[Datum], Fault> {
    match slot_value(values, slot)? {
        Datum::List(items) => Ok(items),
        _ => Err(Fault::Form("many rows need a list for each field".into())),
    }
}

fn empty(need: &Required) -> Fault {
    Fault::Form(format!("{} is required", need.field))
}
