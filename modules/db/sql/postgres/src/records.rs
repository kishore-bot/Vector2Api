//! The answer of a joined read: one row whose columns are `record[]`, read from
//! their binary form. Each becomes the rows of one statement again, so the
//! checks and the reply see the same as with separate statements.
//!
//! Array: dimensions, a null flag, the type of the items, for each dimension its
//! length and lower bound, then each item as a length and its bytes. Record: the
//! number of fields, then for each its type, its length (-1 for NULL) and bytes.

use std::ops::Range;
use std::sync::Arc;

use tokio_postgres::types::Type;
use v2_db::driver::Fault;

use crate::rows::PgRows;

/// The rows of one part. All cells are kept as places in one copy of the bytes.
pub(crate) struct Records {
    data: Arc<[u8]>,
    /// The type and the place of each cell, row after row. None is NULL.
    cells: Vec<(Type, Option<Range<usize>>)>,
    width: usize,
    rows: usize,
}

impl Records {
    pub(crate) fn len(&self) -> usize {
        self.rows
    }

    pub(crate) fn cell(&self, row: usize, column: usize) -> Result<(&Type, Option<&[u8]>), Fault> {
        let found = (row < self.rows && column < self.width)
            .then(|| self.cells.get(row * self.width + column))
            .flatten()
            .ok_or_else(|| Fault::Broken(format!("cell {row}, {column} is not in the answer")))?;
        Ok((&found.0, found.1.clone().and_then(|at| self.data.get(at))))
    }

    /// The bytes of one `record[]` whose records have `width` fields.
    pub(crate) fn read(data: &[u8], width: usize) -> Result<Self, Fault> {
        let data: Arc<[u8]> = data.into();
        let mut at = 0;
        let dimensions = number(&data, &mut at)?;
        let _null_flag = number(&data, &mut at)?;
        let _item_type = number(&data, &mut at)?;
        let rows = match dimensions {
            0 => 0,
            1 => {
                let length = number(&data, &mut at)?;
                let _lower = number(&data, &mut at)?;
                usize::try_from(length).map_err(|_| bad())?
            }
            _ => return Err(bad()),
        };
        // Each item takes at least eight bytes, so a wrong length cannot reserve more.
        let mut cells = Vec::with_capacity(rows.min(data.len() / 8).saturating_mul(width));
        for _ in 0..rows {
            let _length = number(&data, &mut at)?;
            let fields = usize::try_from(number(&data, &mut at)?).map_err(|_| bad())?;
            if fields != width {
                return Err(bad());
            }
            for _ in 0..width {
                let oid = u32::from_be_bytes(number(&data, &mut at)?.to_be_bytes());
                let kind = Type::from_oid(oid)
                    .ok_or_else(|| Fault::Form(format!("a column has the type {oid}, which is not read")))?;
                let length = number(&data, &mut at)?;
                let place = match usize::try_from(length) {
                    Ok(length) => {
                        let end = at.checked_add(length).filter(|end| *end <= data.len()).ok_or_else(bad)?;
                        let place = at..end;
                        at = end;
                        Some(place)
                    }
                    Err(_) => None,
                };
                cells.push((kind, place));
            }
        }
        Ok(Self { data, cells, width, rows })
    }
}

/// One `Records` for each column of the only row, with the widths of the parts.
pub(crate) fn split(answer: &PgRows, widths: &[usize]) -> Result<Vec<PgRows>, Fault> {
    widths
        .iter()
        .enumerate()
        .map(|(column, width)| Records::read(answer.raw(column)?, *width).map(PgRows::of_records))
        .collect()
}

fn number(data: &[u8], at: &mut usize) -> Result<i32, Fault> {
    let bytes = data.get(*at..*at + 4).and_then(|found| found.try_into().ok()).ok_or_else(bad)?;
    *at += 4;
    Ok(i32::from_be_bytes(bytes))
}

fn bad() -> Fault {
    Fault::Broken("the joined answer of the database has a form that is not read".into())
}

#[cfg(test)]
mod tests {
    use v2_db::datum::Datum;
    use v2_db::driver::Rows;

    use super::*;

    fn int(out: &mut Vec<u8>, value: i32) {
        out.extend_from_slice(&value.to_be_bytes());
    }

    /// `record[]` of (int8, text or NULL).
    fn array(rows: &[(i64, Option<&str>)]) -> Vec<u8> {
        let mut out = Vec::new();
        int(&mut out, i32::from(!rows.is_empty()));
        int(&mut out, 0);
        int(&mut out, 2249);
        if rows.is_empty() {
            return out;
        }
        int(&mut out, i32::try_from(rows.len()).unwrap());
        int(&mut out, 1);
        for (number, text) in rows {
            let mut record = Vec::new();
            int(&mut record, 2);
            int(&mut record, 20);
            int(&mut record, 8);
            record.extend_from_slice(&number.to_be_bytes());
            int(&mut record, 25);
            match text {
                Some(text) => {
                    int(&mut record, i32::try_from(text.len()).unwrap());
                    record.extend_from_slice(text.as_bytes());
                }
                None => int(&mut record, -1),
            }
            int(&mut out, i32::try_from(record.len()).unwrap());
            out.extend(record);
        }
        out
    }

    #[test]
    fn several_rows_and_a_null_come_back() {
        let rows = PgRows::of_records(Records::read(&array(&[(7, Some("a")), (8, None)]), 2).unwrap());
        assert_eq!((rows.len(), rows.count()), (2, 2));
        assert_eq!(rows.get(0, 0).unwrap(), Datum::Int(7));
        assert_eq!(rows.get(0, 1).unwrap(), Datum::Text("a".into()));
        assert_eq!(rows.get(1, 1).unwrap(), Datum::Null);
        let mut json = Vec::new();
        rows.write_json(1, 0, &mut json).unwrap();
        rows.write_json(1, 1, &mut json).unwrap();
        assert_eq!(json, b"8null");
    }

    #[test]
    fn an_empty_array_is_no_row() {
        let rows = PgRows::of_records(Records::read(&array(&[]), 2).unwrap());
        assert_eq!(rows.len(), 0);
        assert!(rows.get(0, 0).is_err());
    }

    #[test]
    fn a_cut_or_wrong_answer_is_a_fault() {
        let whole = array(&[(7, Some("abc"))]);
        assert!(Records::read(&whole[..whole.len() - 1], 2).is_err());
        assert!(Records::read(&whole, 3).is_err());
    }
}
