//! The rows of one statement. A cell is read from the row when it is asked for,
//! by the kind of its column; text is borrowed, not copied, on the way to JSON.

use std::sync::Arc;

use neo4rs::{BoltBytes, Row};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};
use v2_db::json::time_text;
use v2_db::model::Kind;
use v2_schema::Value;
use v2_schema::json::{write_str, write_value};

use crate::cypher::stmt::{Col, Stmt};
use crate::value::time;

/// The rows of a statement, or only the number of changed rows.
pub struct NeoRows {
    rows: Vec<Row>,
    cols: Option<Arc<[Col]>>,
    count: u64,
}

/// One cell, borrowed from its row.
enum Cell<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(&'a str),
    Bytes(bytes::Bytes),
}

impl NeoRows {
    pub(crate) fn new(rows: Vec<Row>, stmt: &Stmt) -> Self {
        let count = rows.len() as u64;
        Self { rows, cols: Some(Arc::clone(&stmt.cols)), count }
    }

    pub(crate) fn counted(count: u64) -> Self {
        Self { rows: Vec::new(), cols: None, count }
    }

    fn cell(&self, row: usize, column: usize) -> Result<(Kind, Cell<'_>), Fault> {
        let row = self
            .rows
            .get(row)
            .ok_or_else(|| Fault::Broken(format!("row {row} is not in the answer")))?;
        let col = self
            .cols
            .as_deref()
            .and_then(|cols| cols.get(column))
            .ok_or_else(|| Fault::Broken(format!("column {column} is not in the answer")))?;
        let bad = |error: &dyn std::fmt::Display| {
            Fault::Form(format!("column {column} does not have the kind {:?}: {error}", col.kind))
        };
        let name = &*col.name;
        let cell = match col.kind {
            Kind::Bool => row.get::<Option<bool>>(name).map_err(|e| bad(&e))?.map(Cell::Bool),
            Kind::Int | Kind::Duration => row.get::<Option<i64>>(name).map_err(|e| bad(&e))?.map(Cell::Int),
            // A float that another tool stored as a whole number is still a float.
            Kind::Float => match row.get::<Option<f64>>(name) {
                Ok(found) => found.map(Cell::Float),
                Err(_) => row.get::<Option<i64>>(name).map_err(|e| bad(&e))?.map(|n| Cell::Float(n as f64)),
            },
            Kind::Text | Kind::Date | Kind::TimeOfDay | Kind::Time | Kind::Uuid | Kind::Decimal | Kind::Json => {
                row.get::<Option<&str>>(name).map_err(|e| bad(&e))?.map(Cell::Text)
            }
            Kind::Bytes => row.get::<Option<BoltBytes>>(name).map_err(|e| bad(&e))?.map(|found| Cell::Bytes(found.value)),
        };
        Ok((col.kind, cell.unwrap_or(Cell::Null)))
    }
}

impl Rows for NeoRows {
    fn count(&self) -> u64 {
        self.count
    }

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, row: usize, column: usize) -> Result<Datum, Fault> {
        Ok(match self.cell(row, column)? {
            (_, Cell::Null) => Datum::Null,
            (_, Cell::Bool(flag)) => Datum::Bool(flag),
            (_, Cell::Int(number)) => Datum::Int(number),
            (_, Cell::Float(number)) => Datum::Float(number),
            (Kind::Time, Cell::Text(text)) => Datum::Time(time::parse(text).map_err(Fault::Form)?),
            (_, Cell::Text(text)) => Datum::Text(text.into()),
            (_, Cell::Bytes(raw)) => Datum::Bytes(raw.as_ref().into()),
        })
    }

    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault> {
        match self.cell(row, column)? {
            (_, Cell::Null) => out.extend_from_slice(b"null"),
            (_, Cell::Bool(flag)) => write_value(out, &Value::Bool(flag)),
            (_, Cell::Int(number)) => write_value(out, &Value::Int(number)),
            (_, Cell::Float(number)) if number.is_finite() => write_value(out, &Value::Float(number)),
            (_, Cell::Float(_)) => return Err(Fault::Broken("NaN and infinity have no JSON form".into())),
            // The stored text has always six digits; `isoformat()` leaves out zero ones.
            (Kind::Time, Cell::Text(text)) => {
                write_str(out, &time_text(time::parse(text).map_err(Fault::Form)?)?);
            }
            (Kind::Json, Cell::Text(text)) => out.extend_from_slice(text.as_bytes()),
            (_, Cell::Text(text)) => write_str(out, text),
            (_, Cell::Bytes(raw)) => v2_schema::base64url::write_bytes(out, &raw),
        }
        Ok(())
    }
}
