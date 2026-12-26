//! The result of one statement: documents as they came, read column by column
//! when asked, or the numbers that an aggregation made.

use std::sync::Arc;

use mongodb::bson::raw::{RawBsonRef, RawDocumentBuf};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};
use v2_db::model::Kind;

use crate::read_value;
use crate::spec::Key;

/// The columns that a statement gives, in the order of the `Op`.
pub(crate) type Columns = Arc<[Key]>;

enum Body {
    /// Changed rows: nothing came back.
    Count,
    Documents { documents: Vec<RawDocumentBuf>, columns: Columns },
    Values { rows: Vec<Vec<Datum>>, kinds: Arc<[Kind]> },
}

/// The rows of one statement.
pub struct MongoRows {
    count: u64,
    body: Body,
}

impl MongoRows {
    pub(crate) fn changed(count: u64) -> Self {
        Self { count, body: Body::Count }
    }

    pub(crate) fn documents(documents: Vec<RawDocumentBuf>, columns: Columns) -> Self {
        Self { count: documents.len() as u64, body: Body::Documents { documents, columns } }
    }

    pub(crate) fn values(rows: Vec<Vec<Datum>>, kinds: Arc<[Kind]>) -> Self {
        Self { count: rows.len() as u64, body: Body::Values { rows, kinds } }
    }

    fn cell<'a>(
        documents: &'a [RawDocumentBuf],
        columns: &'a [Key],
        row: usize,
        column: usize,
    ) -> Result<(&'a Key, Option<RawBsonRef<'a>>), Fault> {
        let (Some(document), Some(key)) = (documents.get(row), columns.get(column)) else {
            return Err(Fault::Broken("a row or a column that is not there".into()));
        };
        let raw = document
            .get(&*key.name)
            .map_err(|_| Fault::Form("a stored row is damaged".into()))?;
        Ok((key, raw))
    }

    fn value(rows: &[Vec<Datum>], row: usize, column: usize) -> Result<&Datum, Fault> {
        rows.get(row)
            .and_then(|cells| cells.get(column))
            .ok_or_else(|| Fault::Broken("a row or a column that is not there".into()))
    }
}

impl Rows for MongoRows {
    fn count(&self) -> u64 {
        self.count
    }

    fn len(&self) -> usize {
        match &self.body {
            Body::Count => 0,
            Body::Documents { documents, .. } => documents.len(),
            Body::Values { rows, .. } => rows.len(),
        }
    }

    fn get(&self, row: usize, column: usize) -> Result<Datum, Fault> {
        match &self.body {
            Body::Count => Err(Fault::Broken("this statement gives no rows".into())),
            Body::Documents { documents, columns } => {
                let (key, raw) = Self::cell(documents, columns, row, column)?;
                read_value::datum(key.kind, &key.name, raw)
            }
            Body::Values { rows, .. } => Self::value(rows, row, column).cloned(),
        }
    }

    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault> {
        match &self.body {
            Body::Count => Err(Fault::Broken("this statement gives no rows".into())),
            Body::Documents { documents, columns } => {
                let (key, raw) = Self::cell(documents, columns, row, column)?;
                read_value::write(key.kind, &key.name, raw, out)
            }
            Body::Values { rows, kinds } => {
                match (kinds.get(column), Self::value(rows, row, column)?) {
                    // A JSON value is its own JSON text.
                    (Some(Kind::Json), Datum::Text(text)) => out.extend_from_slice(text.as_bytes()),
                    (_, value) => v2_db::json::datum(value, out)?,
                }
                Ok(())
            }
        }
    }
}
