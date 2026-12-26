//! Locks and checks the targets of the written links, before the rows are written.

use std::collections::HashMap;

use neo4rs::{BoltType, Row};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};

use crate::cypher::link::Link;
use crate::cypher::stmt::slot_value;
use crate::run::keys::{Key, key_of};
use crate::run::rows::NeoRows;
use crate::server::tx::NeoTx;
use crate::value::encode::{null, string, strings};

/// The element id of the target of one row, or null for an empty link.
///
/// # Errors
/// The target is not there, or belongs to another tenant: `Missing`.
pub(crate) async fn one(tx: &mut NeoTx, link: &Link, values: &[Datum]) -> Result<BoltType, Fault> {
    if slot_value(values, link.slot)?.is_null() {
        return Ok(null());
    }
    let found = checked(tx, link, values).await?;
    let row = found.first().ok_or_else(|| missing(link))?;
    Ok(string(&super::text(row, "c0")?))
}

/// The element id of the target of each row of a list.
///
/// # Errors
/// A target is not there, or belongs to another tenant: `Missing`.
pub(crate) async fn many(tx: &mut NeoTx, link: &Link, values: &[Datum]) -> Result<Vec<BoltType>, Fault> {
    let Datum::List(items) = slot_value(values, link.slot)? else {
        return Err(Fault::Form("a list of links is needed".into()));
    };
    if items.iter().all(Datum::is_null) {
        return Ok(items.iter().map(|_| null()).collect());
    }
    let found = checked(tx, link, values).await?;
    let kind = link.recheck.cols.get(1).map(|col| col.kind).ok_or_else(|| {
        Fault::Broken("the link check has no key column".into())
    })?;
    let ids = NeoRows::new(found, &link.recheck);
    let mut by_key: HashMap<Key, String> = HashMap::with_capacity(ids.len());
    for row in 0..ids.len() {
        let (Datum::Text(id), key) = (ids.get(row, 0)?, ids.get(row, 1)?) else {
            return Err(Fault::Form("a node id is not text".into()));
        };
        by_key.insert(key_of(kind, &key)?, id.to_string());
    }
    items
        .iter()
        .map(|item| {
            if item.is_null() {
                return Ok(null());
            }
            by_key.get(&key_of(kind, item)?).map(|id| string(id)).ok_or_else(|| missing(link))
        })
        .collect()
}

/// Locks the targets, then reads in a second statement which of them still match:
/// a row that changed while the lock was waited for must not count.
async fn checked(tx: &mut NeoTx, link: &Link, values: &[Datum]) -> Result<Vec<Row>, Fault> {
    let ids = super::ids(tx, &link.lock, values).await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    tx.rows(link.recheck.query(values)?.param("ids", strings(&ids))).await
}

fn missing(link: &Link) -> Fault {
    Fault::Missing { field: link.field.to_string() }
}
