//! The rows of one statement. A cell is read from the row when it is asked for,
//! by the kind of its column; nothing is copied per cell.

use std::sync::Arc;

use mysql_async::{Row, Value};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};
use v2_db::model::Kind;

use crate::json;
use crate::value;

/// The result of one `Op`: the rows of its last read (in their order), the count of
/// its writes, and the kinds of the columns.
pub struct MyRows {
    pub(crate) rows: Vec<Row>,
    pub(crate) kinds: Arc<[Kind]>,
    pub(crate) count: u64,
    /// The row at each position, when the rows were put in the order of their keys.
    pub(crate) order: Option<Vec<usize>>,
}

impl MyRows {
    /// The answer of an op that gives nothing, with its count.
    #[must_use]
    pub fn empty(count: u64) -> Self {
        Self {
            rows: Vec::new(),
            kinds: Arc::from([]),
            count,
            order: None,
        }
    }

    fn cell(&self, row: usize, column: usize) -> Result<(Kind, &Value), Fault> {
        let index = match &self.order {
            Some(order) => *order
                .get(row)
                .ok_or_else(|| Fault::Broken(format!("row {row} is not in the answer")))?,
            None => row,
        };
        let kind = *self
            .kinds
            .get(column)
            .ok_or_else(|| Fault::Broken(format!("column {column} is not in the answer")))?;
        let value = self
            .rows
            .get(index)
            .and_then(|found| found.as_ref(column))
            .ok_or_else(|| Fault::Broken(format!("cell {row},{column} is not in the answer")))?;
        Ok((kind, value))
    }
}

impl Rows for MyRows {
    fn count(&self) -> u64 {
        self.count
    }

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, row: usize, column: usize) -> Result<Datum, Fault> {
        let (kind, value) = self.cell(row, column)?;
        value::datum(kind, value)
    }

    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault> {
        let (kind, value) = self.cell(row, column)?;
        json::write_cell(kind, value, out)
    }
}
