//! What a run does with a prepared action inside a transaction.

mod delete;
mod insert;
mod keys;
mod links;
mod put;
mod update;

pub(crate) mod counter;
pub(crate) mod rows;

use neo4rs::Row;
use v2_db::datum::Datum;
use v2_db::driver::Fault;

use crate::cypher::prepare::Action;
use crate::cypher::stmt::Stmt;
use crate::run::counter::Counters;
use crate::run::rows::NeoRows;
use crate::server::tx::NeoTx;
use crate::value::encode::strings;

pub(crate) async fn action(
    tx: &mut NeoTx,
    counters: &Counters,
    action: &Action,
    values: &[Datum],
) -> Result<NeoRows, Fault> {
    match action {
        Action::Read(stmt) => {
            let rows = tx.rows(stmt.query(values)?).await?;
            Ok(NeoRows::new(rows, stmt))
        }
        Action::SelectLock { lock, read } => {
            let ids = ids(tx, lock, values).await?;
            if ids.is_empty() {
                return Ok(NeoRows::new(Vec::new(), read));
            }
            let rows = tx.rows(read.query(values)?.param("ids", strings(&ids))).await?;
            Ok(NeoRows::new(rows, read))
        }
        Action::Lock(stmt) => {
            let rows = tx.rows(stmt.query(values)?).await?;
            Ok(NeoRows::counted(number(&rows)?))
        }
        Action::Insert(plan) => insert::one(tx, counters, plan, values).await,
        Action::InsertMany(plan) => insert::many(tx, counters, plan, values).await,
        Action::Update(plan) => update::one(tx, plan, values).await,
        Action::UpdateMany(plan) => update::many(tx, plan, values).await,
        Action::Delete(plan) => delete::delete(tx, plan, values).await,
        Action::Put(plan) => put::put(tx, counters, plan, values).await,
    }
}

/// The column `c0` of a statement that returns ids.
async fn ids(tx: &mut NeoTx, stmt: &Stmt, values: &[Datum]) -> Result<Vec<String>, Fault> {
    let rows = tx.rows(stmt.query(values)?).await?;
    rows.iter().map(|row| text(row, "c0")).collect()
}

fn text(row: &Row, column: &str) -> Result<String, Fault> {
    row.get::<String>(column)
        .map_err(|error| Fault::Form(format!("column {column} is not text: {error}")))
}

/// The number in `c0` of the first row.
fn number(rows: &[Row]) -> Result<u64, Fault> {
    let row = rows.first().ok_or_else(|| Fault::Broken("a count gave no row".into()))?;
    let number = row
        .get::<i64>("c0")
        .map_err(|error| Fault::Form(format!("a count is not a number: {error}")))?;
    u64::try_from(number).map_err(|_| Fault::Form("a count is below zero".into()))
}
