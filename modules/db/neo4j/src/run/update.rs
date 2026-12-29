//! Runs a change: the links, the row locks, then the write. The write reads the
//! rows again after the locks, so it judges what is really there.

use std::collections::{HashMap, HashSet};

use neo4rs::{BoltList, BoltMap, BoltString, BoltType};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};

use crate::cypher::stmt::slot_value;
use crate::cypher::update::Update;
use crate::cypher::update_many::UpdateMany;
use crate::run::keys::{Key, key_of};
use crate::run::links;
use crate::run::rows::NeoRows;
use crate::server::tx::NeoTx;
use crate::value::encode::{Enc, encode, string, strings};

pub(super) async fn one(tx: &mut NeoTx, plan: &Update, values: &[Datum]) -> Result<NeoRows, Fault> {
    for need in &plan.required {
        if slot_value(values, need.slot)?.is_null() {
            return Err(Fault::Form(format!("{} is required", need.field)));
        }
    }
    // The targets of the links are locked before the rows, as a delete locks a parent first.
    let mut targets = Vec::with_capacity(plan.links.len());
    for link in &plan.links {
        targets.push(links::one(tx, link, values).await?);
    }
    let ids = super::ids(tx, &plan.lock, values).await?;
    if ids.is_empty() {
        return Ok(NeoRows::counted(0));
    }
    let mut query = plan.write.query(values)?.param("ids", strings(&ids));
    for (i, target) in targets.into_iter().enumerate() {
        query = query.param(&format!("tid{i}"), target);
    }
    let rows = tx.rows(query).await?;
    if plan.gives {
        Ok(NeoRows::new(rows, &plan.write))
    } else {
        Ok(NeoRows::counted(super::number(&rows)?))
    }
}

pub(super) async fn many(tx: &mut NeoTx, plan: &UpdateMany, values: &[Datum]) -> Result<NeoRows, Fault> {
    let keys = list(values, plan.key_slot, None)?;
    let count = keys.len();
    if count == 0 {
        return Ok(NeoRows::counted(0));
    }
    let wanted = keys.iter().map(|key| key_of(plan.key_kind, key)).collect::<Result<Vec<_>, _>>()?;
    if wanted.iter().collect::<HashSet<_>>().len() != count {
        return Err(Fault::Form("one key is in the list twice".into()));
    }
    for need in &plan.required {
        if list(values, need.slot, Some(count))?.iter().any(Datum::is_null) {
            return Err(Fault::Form(format!("{} is required", need.field)));
        }
    }
    let cells = plan
        .cells
        .iter()
        .map(|cell| list(values, cell.slot, Some(count)))
        .collect::<Result<Vec<_>, _>>()?;
    let mut targets = Vec::with_capacity(plan.links.len());
    for link in &plan.links {
        targets.push(links::many(tx, link, values).await?);
    }

    let bound = encode(Enc::List(plan.key_kind), slot_value(values, plan.key_slot)?)?;
    let locked = tx.rows(plan.lock.query(values)?.param("keys", bound)).await?;
    let found = NeoRows::new(locked, &plan.lock);
    let mut by_key: HashMap<Key, String> = HashMap::with_capacity(found.len());
    for row in 0..found.len() {
        let (Datum::Text(id), key) = (found.get(row, 0)?, found.get(row, 1)?) else {
            return Err(Fault::Form("a node id is not text".into()));
        };
        by_key.insert(key_of(plan.key_kind, &key)?, id.to_string());
    }

    let mut rows = Vec::with_capacity(by_key.len());
    for (i, key) in wanted.iter().enumerate() {
        let Some(id) = by_key.get(key) else { continue };
        let mut row = BoltMap::with_capacity(plan.cells.len() + targets.len() + 1);
        row.put(BoltString::from("id"), string(id));
        for (cell, list) in plan.cells.iter().zip(&cells) {
            row.put(BoltString::from(cell.name.as_str()), encode(cell.enc, &list[i])?);
        }
        for (link, target) in targets.iter().enumerate() {
            row.put(BoltString::from(format!("l{link}").as_str()), target[i].clone());
        }
        rows.push(BoltType::Map(row));
    }
    let changed = if rows.is_empty() {
        0
    } else {
        let query = plan.write.query(values)?.param("rows", BoltType::List(BoltList::from(rows)));
        super::number(&tx.rows(query).await?)?
    };
    // As PostgreSQL: a row with an owner that was not changed is answered as missing.
    if let Some(owner) = &plan.owner
        && changed < count as u64
    {
        return Err(Fault::Missing { field: owner.to_string() });
    }
    Ok(NeoRows::counted(changed))
}

/// The list of a slot, with the length of the list of keys.
fn list(values: &[Datum], slot: u16, count: Option<usize>) -> Result<&[Datum], Fault> {
    match slot_value(values, slot)? {
        Datum::List(items) if count.is_none_or(|count| items.len() == count) => Ok(items),
        _ => Err(Fault::Form("many rows need lists of one length".into())),
    }
}
