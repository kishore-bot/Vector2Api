//! The result of one statement: documents as they came, read column by column
//! when asked, or the numbers that an aggregation made.

use std::sync::Arc;

use mongodb::bson::raw::{RawBsonRef, RawDocumentBuf};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};
use v2_db::model::Kind;

use crate::read_value;
use crate::spec::{Given, Key};

/// The columns that a statement gives, in the order of the `Op`.
pub(crate) type Columns = Arc<Given>;

enum Body {
    /// Changed rows: nothing came back.
    Count,
    /// `added` is the last column of a `put`: whether its row is new.
    Documents { documents: Vec<RawDocumentBuf>, columns: Columns, added: Option<bool> },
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
        Self { count: documents.len() as u64, body: Body::Documents { documents, columns, added: None } }
    }

    /// The row of a `put`.
    pub(crate) fn added(mut self, new: bool) -> Self {
        if let Body::Documents { added, .. } = &mut self.body {
            *added = Some(new);
        }
        self
    }

    pub(crate) fn values(rows: Vec<Vec<Datum>>, kinds: Arc<[Kind]>) -> Self {
        Self { count: rows.len() as u64, body: Body::Values { rows, kinds } }
    }

    fn cell<'a>(
        documents: &'a [RawDocumentBuf],
        columns: &'a Given,
        row: usize,
        column: usize,
    ) -> Result<(&'a Key, Option<RawBsonRef<'a>>), Fault> {
        let (Some(document), Some(key)) = (documents.get(row), columns.keys.get(column)) else {
            return Err(Fault::Broken("a row or a column that is not there".into()));
        };
        let raw = document
            .get(&*key.name)
            .map_err(|_| Fault::Form("a stored row is damaged".into()))?;
        // An optional field that an old row lacks reads as empty; a required one
        // has nothing to give.
        if raw.is_none() && !key.nullable {
            // Trouble of the stored data, not of what the client sent.
            return Err(Fault::Broken(format!(
                "{}.{}: a stored row lacks this field. Old rows need a value for it: give them one with an update in MongoDB, or make the field optional",
                columns.model, key.name
            )));
        }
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
            Body::Documents { documents, columns, added } => {
                if let Some(new) = added.filter(|_| column == columns.keys.len()) {
                    return Ok(Datum::Bool(new));
                }
                let (key, raw) = Self::cell(documents, columns, row, column)?;
                read_value::datum(key.kind, &key.name, raw)
            }
            Body::Values { rows, .. } => Self::value(rows, row, column).cloned(),
        }
    }

    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault> {
        match &self.body {
            Body::Count => Err(Fault::Broken("this statement gives no rows".into())),
            Body::Documents { documents, columns, added } => {
                if let Some(new) = added.filter(|_| column == columns.keys.len()) {
                    out.extend_from_slice(if new { b"true" } else { b"false" });
                    return Ok(());
                }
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

#[cfg(test)]
mod tests {
    use mongodb::bson::doc;

    use super::*;

    #[test]
    fn a_missing_field_is_empty_when_optional_and_names_model_and_field_when_required() {
        let key = |name: &str, nullable| Key { name: name.into(), kind: Kind::Int, nullable };
        let columns = Arc::new(Given { model: "Task".into(), keys: [key("n", true), key("size", false)].into() });
        let row = RawDocumentBuf::try_from(doc! { "other": 1 }).expect("a document");
        let rows = MongoRows::documents(vec![row], columns);
        assert_eq!(rows.get(0, 0), Ok(Datum::Null));
        let Err(Fault::Broken(text)) = rows.get(0, 1) else { panic!("must be refused") };
        assert!(text.starts_with("Task.size:"), "{text}");
        assert!(text.contains("Old rows need a value"), "{text}");
    }
}
