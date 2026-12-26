//! Runs a `put`: change the row when it is there, else `MERGE` it.

use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};

use crate::cypher::put::PutRow;
use crate::run::counter::Counters;
use crate::run::links;
use crate::run::rows::NeoRows;
use crate::server::tx::NeoTx;
use crate::value::encode::strings;

pub(super) async fn put(
    tx: &mut NeoTx,
    counters: &Counters,
    plan: &PutRow,
    values: &[Datum],
) -> Result<NeoRows, Fault> {
    let ids = super::ids(tx, &plan.lock, values).await?;
    if !ids.is_empty() {
        // As PostgreSQL: a missing owner is told also when the row is there.
        for link in &plan.insert.links {
            links::one(tx, link, values).await?;
        }
        return found(tx, plan, values, &ids).await;
    }
    let made = super::insert::one(tx, counters, &plan.insert, values).await?;
    if made.get(0, plan.new_column)? == Datum::Bool(true) {
        return Ok(made);
    }
    // Another transaction added it while this one waited, or the tenant or
    // deleted rule hides it: that row is never changed or given.
    let ids = super::ids(tx, &plan.lock, values).await?;
    if ids.is_empty() {
        return Err(Fault::Taken { rule: plan.rule.clone() });
    }
    found(tx, plan, values, &ids).await
}

async fn found(tx: &mut NeoTx, plan: &PutRow, values: &[Datum], ids: &[String]) -> Result<NeoRows, Fault> {
    let rows = tx.rows(plan.found.query(values)?.param("ids", strings(ids))).await?;
    Ok(NeoRows::new(rows, &plan.found))
}
