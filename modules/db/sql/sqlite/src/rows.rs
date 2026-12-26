//! The rows of one statement. Cells are the values SQLite gave, kept as they are:
//! JSON is written from them by the kinds of the columns, and `get` reads the
//! same cells as typed values.

use std::sync::Arc;

use rusqlite::types::Value;
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};
use v2_db::model::Kind;

use crate::json;
use crate::time;

pub struct SqliteRows {
    rows: Vec<Vec<Value>>,
    kinds: Arc<[Kind]>,
    count: u64,
}

impl SqliteRows {
    pub(crate) fn new(rows: Vec<Vec<Value>>, kinds: Arc<[Kind]>, count: u64) -> Self {
        Self { rows, kinds, count }
    }

    fn cell(&self, row: usize, column: usize) -> Result<(Kind, &Value), Fault> {
        let cells = self
            .rows
            .get(row)
            .ok_or_else(|| Fault::Broken(format!("row {row} is not in the answer")))?;
        let value = cells
            .get(column)
            .ok_or_else(|| Fault::Broken(format!("column {column} is not in the answer")))?;
        let kind = self
            .kinds
            .get(column)
            .copied()
            .ok_or_else(|| Fault::Broken(format!("column {column} has no kind")))?;
        Ok((kind, value))
    }
}

impl Rows for SqliteRows {
    fn count(&self) -> u64 {
        self.count
    }

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, row: usize, column: usize) -> Result<Datum, Fault> {
        let (kind, cell) = self.cell(row, column)?;
        datum(kind, cell).map_err(|why| Fault::Form(format!("column {column}: {why}")))
    }

    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault> {
        let (kind, cell) = self.cell(row, column)?;
        json::write(kind, cell, out)
    }

    /// A document is a TEXT, which SQLite keeps as it is.
    fn keeps_documents(&self) -> bool {
        true
    }
}

/// One cell as a datum: dates, UUIDs and decimals are text, times are microseconds.
fn datum(kind: Kind, cell: &Value) -> Result<Datum, String> {
    Ok(match cell {
        Value::Null => Datum::Null,
        Value::Integer(number) if kind == Kind::Bool => Datum::Bool(*number != 0),
        Value::Integer(number) if kind == Kind::Float => Datum::Float(*number as f64),
        Value::Integer(number) => Datum::Int(*number),
        Value::Real(number) => Datum::Float(*number),
        Value::Text(text) if kind == Kind::Time => {
            Datum::Time(time::micros(text).ok_or_else(|| "a time column holds no time".to_owned())?)
        }
        Value::Text(text) => Datum::Text(Arc::from(text.as_str())),
        // As PostgreSQL reads BYTEA. No kind of field is bytes, and JSON refuses them.
        Value::Blob(bytes) => Datum::Bytes(Arc::from(bytes.as_slice())),
    })
}
