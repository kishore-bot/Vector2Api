//! Rows that came back from the server. A cell is read from the bytes of the
//! row when it is asked for; nothing is copied per cell.

use tokio_postgres::Row;
use tokio_postgres::types::{FromSql, Type};
use v2_db::datum::Datum;
use v2_db::driver::{Fault, Rows};

use crate::bind::PG_EPOCH_MICROS;
use crate::records::Records;
use crate::text;

/// The raw bytes of one cell, borrowed from the row.
pub(crate) struct Raw<'a>(pub(crate) &'a [u8]);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

/// The rows of one statement. `count` is what the driver computed: the rows,
/// or the changed rows when nothing comes back.
pub struct PgRows {
    rows: Vec<Row>,
    /// Set instead of `rows` for one part of a joined read (`records.rs`).
    records: Option<Records>,
    count: u64,
    /// Columns before this one belong to the driver (owner check, changed mark).
    offset: usize,
}

impl PgRows {
    pub(crate) fn new(rows: Vec<Row>, affected: u64) -> Self {
        let count = if rows.is_empty() {
            affected
        } else {
            rows.len() as u64
        };
        Self {
            rows,
            records: None,
            count,
            offset: 0,
        }
    }

    pub(crate) fn of_records(records: Records) -> Self {
        let count = records.len() as u64;
        Self { rows: Vec::new(), records: Some(records), count, offset: 0 }
    }

    /// The bytes of one cell of the first row, to read a joined answer.
    pub(crate) fn raw(&self, column: usize) -> Result<&[u8], Fault> {
        let (_, raw) = self.cell(0, column)?;
        raw.ok_or_else(|| Fault::Broken("a joined read gave no list".into()))
    }

    /// Columns in each row, as the driver sees them (before any hidden one).
    pub(crate) fn width(&self) -> usize {
        self.rows.first().map_or(0, |row| row.columns().len()).saturating_sub(self.offset)
    }

    /// Keeps the rows whose column `column` is not NULL, and hides the columns
    /// up to it from the caller. Used by an update with an owner check.
    pub(crate) fn keep_changed(mut self, column: usize) -> Self {
        self.rows
            .retain(|row| matches!(row.try_get::<_, Option<Raw<'_>>>(column), Ok(Some(_))));
        self.count = self.rows.len() as u64;
        self.offset = column + 1;
        self
    }

    /// The owner check of an update with `owned`: its value in the first row.
    pub(crate) fn owner_ok(&self, column: usize) -> Result<bool, Fault> {
        match self.get(0, column)? {
            Datum::Bool(flag) => Ok(flag),
            _ => Err(Fault::Broken("the owner check gave no answer".into())),
        }
    }

    /// The raw cell, or None for NULL. The bytes point into the row, so no copy.
    fn cell(&self, row: usize, column: usize) -> Result<(&Type, Option<&[u8]>), Fault> {
        if let Some(records) = &self.records {
            return records.cell(row, column);
        }
        let about: &Row = self
            .rows
            .get(row)
            .ok_or_else(|| Fault::Broken(format!("row {row} is not in the answer")))?;
        let ty = about
            .columns()
            .get(column)
            .ok_or_else(|| Fault::Broken(format!("column {column} is not in the answer")))?
            .type_();
        let raw = about
            .try_get::<_, Option<Raw<'_>>>(column)
            .map_err(|e| Fault::Form(format!("column {column} cannot be read: {e}")))?;
        Ok((ty, raw.map(|raw| raw.0)))
    }
}

impl Rows for PgRows {
    fn count(&self) -> u64 {
        self.count
    }

    fn len(&self) -> usize {
        self.records.as_ref().map_or(self.rows.len(), Records::len)
    }

    fn get(&self, row: usize, column: usize) -> Result<Datum, Fault> {
        let (ty, raw) = self.cell(row, column + self.offset)?;
        datum(ty, raw).map_err(|why| Fault::Form(format!("column {column}: {why}")))
    }

    fn write_json(&self, row: usize, column: usize, out: &mut Vec<u8>) -> Result<(), Fault> {
        let (ty, raw) = self.cell(row, column + self.offset)?;
        crate::json::write(ty, raw, out).map_err(|fault| match fault {
            Fault::Form(why) => Fault::Form(format!("column {column}: {why}")),
            other => other,
        })
    }
}

/// One cell as a datum. Dates and UUIDs are text, as the model has them.
fn datum(ty: &Type, raw: Option<&[u8]>) -> Result<Datum, String> {
    let Some(raw) = raw else {
        return Ok(Datum::Null);
    };
    let bad = || format!("the value does not fit the type {ty}");
    Ok(match *ty {
        Type::BOOL => match raw {
            [0] => Datum::Bool(false),
            [1] => Datum::Bool(true),
            _ => return Err(bad()),
        },
        Type::INT2 => Datum::Int(i64::from(i16::from_be_bytes(raw.try_into().map_err(|_| bad())?))),
        Type::INT4 => Datum::Int(i64::from(i32::from_be_bytes(raw.try_into().map_err(|_| bad())?))),
        Type::INT8 => Datum::Int(i64::from_be_bytes(raw.try_into().map_err(|_| bad())?)),
        Type::FLOAT4 => Datum::Float(f64::from(f32::from_be_bytes(raw.try_into().map_err(|_| bad())?))),
        Type::FLOAT8 => Datum::Float(f64::from_be_bytes(raw.try_into().map_err(|_| bad())?)),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::JSON => {
            Datum::Text(std::str::from_utf8(raw).map_err(|_| bad())?.into())
        }
        Type::JSONB => Datum::Text(
            std::str::from_utf8(raw.strip_prefix(&[1]).ok_or_else(bad)?)
                .map_err(|_| bad())?
                .into(),
        ),
        Type::UUID => Datum::Text(text::uuid(raw).ok_or_else(bad)?.into()),
        Type::TIME => Datum::Text(text::time_of_day(raw).ok_or_else(bad)?.into()),
        Type::DATE => Datum::Text(text::date(raw).ok_or_else(|| "a date outside 1 to 9999".to_owned())?.into()),
        Type::TIMESTAMP | Type::TIMESTAMPTZ => {
            let micros = i64::from_be_bytes(raw.try_into().map_err(|_| bad())?);
            if micros == i64::MAX || micros == i64::MIN {
                return Err("infinite times are not supported".into());
            }
            Datum::Time(micros.checked_add(PG_EPOCH_MICROS).ok_or_else(bad)?)
        }
        Type::NUMERIC => Datum::Text(text::numeric(raw).ok_or_else(bad)?.into()),
        Type::BYTEA => Datum::Bytes(raw.into()),
        _ => return Err(format!("the type {ty} is not read yet")),
    })
}
