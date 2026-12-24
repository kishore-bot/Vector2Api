//! The children of a row: `ARRAY(SELECT ROW(...) ...)`, a `record[]` in
//! PostgreSQL's binary form. Each value in it is read as a value of its own
//! column would be, so a date or a decimal has the same text in both places
//! and no JSON is made in the database.
//!
//! ```text
//! array:  dimensions i32, has nulls i32, type i32, then length i32 and lower bound i32
//! record: columns i32, then for each: type u32, length i32 (-1 is NULL), bytes
//! ```

use tokio_postgres::types::Type;
use v2_core::Data;
use v2_core::json;
use v2_core::schema::Type as Shape;

use crate::rows::{data_of, write_one};

/// The bytes that are left to read. Nothing is read past their end.
struct Bytes<'a>(&'a [u8]);

const DAMAGED: &str = "has a damaged list of records";

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let (taken, left) = self.0.split_at_checked(count).ok_or(DAMAGED)?;
        self.0 = left;
        Ok(taken)
    }

    fn int(&mut self) -> Result<i32, String> {
        let raw = self.take(4)?.try_into().map_err(|_| DAMAGED)?;
        Ok(i32::from_be_bytes(raw))
    }

    fn count(&mut self) -> Result<usize, String> {
        usize::try_from(self.int()?).map_err(|_| DAMAGED.into())
    }

    /// The bytes of one value after its length. None for NULL.
    fn value(&mut self) -> Result<Option<&'a [u8]>, String> {
        match self.int()? {
            -1 => Ok(None),
            length => {
                let length = usize::try_from(length).map_err(|_| DAMAGED)?;
                self.take(length).map(Some)
            }
        }
    }

    /// The type and the bytes of the next column of a record.
    fn column(&mut self) -> Result<(Type, Option<&'a [u8]>), String> {
        let number = self.int()?.cast_unsigned();
        let ty = Type::from_oid(number)
            .ok_or_else(|| format!("a value of the type {number} cannot be used"))?;
        Ok((ty, self.value()?))
    }

    /// The head of the array. Returns how many records follow.
    fn records(&mut self, most: usize) -> Result<usize, String> {
        let dimensions = self.int()?;
        self.take(8)?;
        let count = match dimensions {
            0 => 0,
            1 => {
                let count = self.count()?;
                self.take(4)?;
                count
            }
            _ => return Err(DAMAGED.into()),
        };
        if count > most {
            // Never a list that is cut off in silence.
            return Err(format!(
                "has more than {most} rows. Read them in parts, or allow more with MaxLen"
            ));
        }
        Ok(count)
    }

    /// The next record, which must have `columns` columns.
    fn record(&mut self, columns: usize) -> Result<Bytes<'a>, String> {
        let mut record = Bytes(self.value()?.ok_or(DAMAGED)?);
        if record.count()? != columns {
            return Err(DAMAGED.into());
        }
        Ok(record)
    }
}

/// The item type of a list and the most items that it takes.
fn list(shape: &Shape) -> Result<(&Shape, usize), String> {
    match shape {
        Shape::List { item, max_len, .. } => Ok((item, *max_len)),
        _ => Err("holds rows, but the field is no list".into()),
    }
}

/// Writes the records as a JSON list. Objects have the fields of the item in
/// their order; an item that is no object is a record of one column.
pub(crate) fn write(raw: &[u8], shape: &Shape, out: &mut Vec<u8>) -> Result<(), String> {
    let (item, most) = list(shape)?;
    let mut bytes = Bytes(raw);
    out.push(b'[');
    for at in 0..bytes.records(most)? {
        if at > 0 {
            out.push(b',');
        }
        let Shape::Object(fields) = item else {
            let (ty, raw) = bytes.record(1)?.column()?;
            write_one(&ty, raw, item, out)?;
            continue;
        };
        let mut record = bytes.record(fields.len())?;
        out.push(b'{');
        for (at, field) in fields.iter().enumerate() {
            if at > 0 {
                out.push(b',');
            }
            json::write_str(out, &field.name);
            out.push(b':');
            let (ty, raw) = record.column()?;
            write_one(&ty, raw, &field.ty, out).map_err(|m| format!("{}: {m}", field.name))?;
        }
        out.push(b'}');
    }
    out.push(b']');
    Ok(())
}

/// The records as checked data, from which Python objects are built.
pub(crate) fn data(raw: &[u8], shape: &Shape) -> Result<Data, String> {
    let (item, most) = list(shape)?;
    let mut bytes = Bytes(raw);
    let count = bytes.records(most)?;
    let mut items = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let Shape::Object(fields) = item else {
            let (ty, raw) = bytes.record(1)?.column()?;
            items.push(data_of(&ty, raw, item)?);
            continue;
        };
        let mut record = bytes.record(fields.len())?;
        let mut values = Vec::with_capacity(fields.len());
        for field in fields {
            let (ty, raw) = record.column()?;
            let value = data_of(&ty, raw, &field.ty).map_err(|m| format!("{}: {m}", field.name))?;
            values.push(Some(value));
        }
        items.push(Data::Object(values));
    }
    Ok(Data::List(items))
}

#[cfg(test)]
mod tests {
    use v2_core::{Field, Value};

    use super::*;

    fn numbers(max_len: usize) -> Shape {
        Shape::List {
            item: Box::new(Shape::Object(vec![Field {
                name: "id".into(),
                ty: Shape::Int {
                    min: i64::MIN,
                    max: i64::MAX,
                },
                required: true,
                default: None,
            }])),
            min_len: 0,
            max_len,
        }
    }

    /// `{(7),(8)}` of one bigint column.
    fn two() -> Vec<u8> {
        let mut raw = Vec::new();
        for word in [1_i32, 0, 2249, 2, 1] {
            raw.extend(word.to_be_bytes());
        }
        for id in [7_i64, 8] {
            for word in [20_i32, 1, 20, 8] {
                raw.extend(word.to_be_bytes());
            }
            raw.extend(id.to_be_bytes());
        }
        raw
    }

    #[test]
    fn records_become_json_and_data() {
        let mut out = Vec::new();
        write(&two(), &numbers(2), &mut out).unwrap();
        assert_eq!(out, br#"[{"id":7},{"id":8}]"#);
        let id = |n| Data::Object(vec![Some(Data::Value(Value::Int(n)))]);
        assert_eq!(
            data(&two(), &numbers(2)),
            Ok(Data::List(vec![id(7), id(8)]))
        );
        assert!(
            data(&two(), &numbers(1))
                .unwrap_err()
                .contains("more than 1 rows")
        );
    }

    #[test]
    fn damaged_bytes_are_an_error() {
        let whole = two();
        for end in 0..whole.len() {
            assert!(data(&whole[..end], &numbers(9)).is_err(), "{end}");
            assert!(write(&whole[..end], &numbers(9), &mut Vec::new()).is_err());
        }
        // A length and a count that are negative or far too big.
        for at in [0, 12, 20, 24, 32] {
            for word in [-7_i32, i32::MAX] {
                let mut raw = whole.clone();
                raw[at..at + 4].copy_from_slice(&word.to_be_bytes());
                assert!(data(&raw, &numbers(usize::MAX)).is_err(), "{at} {word}");
            }
        }
    }
}
