use tokio_postgres::Row;
use tokio_postgres::types::{FromSql, Kind as Family, Type};
use v2_core::schema::Type as Shape;
use v2_core::{Data, Value, json, parse_json};

use crate::{Error, record, text};

/// The answer to a query.
#[derive(Debug)]
pub struct Rows {
    rows: Vec<Row>,
    changed: u64,
}

/// What a value of a column means, when it is a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The value itself.
    Plain,
    Date,
    DateTime,
    Uuid,
    Decimal,
    Json,
}

impl Kind {
    fn of(ty: &Type) -> Self {
        match *ty {
            Type::DATE => Self::Date,
            Type::TIMESTAMP | Type::TIMESTAMPTZ => Self::DateTime,
            Type::UUID => Self::Uuid,
            Type::NUMERIC => Self::Decimal,
            Type::JSON | Type::JSONB => Self::Json,
            _ => match ty.kind() {
                Family::Domain(inner) => Self::of(inner),
                _ => Self::Plain,
            },
        }
    }
}

/// The bytes as they came.
struct Raw<'a>(&'a [u8]);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

impl Rows {
    /// The answer of a statement that gives no rows, such as `COMMIT`.
    pub fn empty() -> Self {
        Self::new(Vec::new(), 0)
    }

    pub(crate) fn new(rows: Vec<Row>, changed: u64) -> Self {
        Self { rows, changed }
    }

    /// How many rows an insert, update or delete changed.
    pub fn changed(&self) -> u64 {
        self.changed
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Names and kinds. Nothing when there is no row.
    pub fn columns(&self) -> impl Iterator<Item = (&str, Kind)> {
        let columns = self.rows.first().map_or(&[][..], Row::columns);
        columns.iter().map(|c| (c.name(), Kind::of(c.type_())))
    }

    /// One value. Dates, UUIDs, decimal numbers and JSON are text, in the form that
    /// `v2_core::schema` reads.
    ///
    /// # Panics
    /// When there is no such row or column.
    pub fn get(&self, row: usize, column: usize) -> Result<Value, Error> {
        let row = &self.rows[row];
        let about = &row.columns()[column];
        let failed = |message: String| Error::Column {
            name: about.name().into(),
            message,
        };
        match row.try_get::<_, Option<Raw<'_>>>(column) {
            Ok(None) => Ok(Value::Null),
            Ok(Some(Raw(raw))) => {
                read(about.type_(), raw).ok_or_else(|| failed(reason(about.type_())))
            }
            Err(_) => Err(failed("cannot be read".into())),
        }
    }
}

impl Rows {
    /// One value as JSON, as a Python handler would answer with it. `shape` is
    /// the type of the field: JSON columns are written in its order, and a
    /// value that does not fit it is an error, as it is for Python.
    ///
    /// # Panics
    /// When there is no such row or column.
    pub fn write_json(
        &self,
        row: usize,
        column: usize,
        shape: &Shape,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        let row = &self.rows[row];
        let about = &row.columns()[column];
        let failed = |message: String| Error::Column {
            name: about.name().into(),
            message,
        };
        let raw = row
            .try_get::<_, Option<Raw<'_>>>(column)
            .map_err(|_| failed("cannot be read".into()))?;
        write_one(about.type_(), raw.map(|raw| raw.0), shape, out).map_err(failed)
    }

    /// The rows that a query put in one column, `ARRAY(SELECT ROW(...) ...)`,
    /// or None when the column holds a single value.
    ///
    /// # Panics
    /// When there is no such row or column.
    pub fn children(
        &self,
        row: usize,
        column: usize,
        shape: &Shape,
    ) -> Result<Option<Data>, Error> {
        let row = &self.rows[row];
        let about = &row.columns()[column];
        if *about.type_() != Type::RECORD_ARRAY {
            return Ok(None);
        }
        let failed = |message: String| Error::Column {
            name: about.name().into(),
            message,
        };
        let raw = row
            .try_get::<_, Option<Raw<'_>>>(column)
            .map_err(|_| failed("cannot be read".into()))?;
        data_of(about.type_(), raw.map(|raw| raw.0), shape)
            .map(Some)
            .map_err(failed)
    }
}

const NULL: &str = "is NULL, but the field has no `| None`";
const BAD_JSON: &str = "the JSON does not fit the type";

/// The type without its `| None`, and whether it has one.
fn plain(shape: &Shape) -> (&Shape, bool) {
    match shape {
        Shape::Nullable(inner) => (inner, true),
        shape => (shape, false),
    }
}

/// The text of a JSON value. None for another type.
fn json_text<'a>(ty: &Type, raw: &'a [u8]) -> Option<Result<&'a [u8], String>> {
    match *ty {
        Type::JSON => Some(Ok(raw)),
        // Starts with the number of the format.
        Type::JSONB => Some(raw.strip_prefix(&[1]).ok_or_else(|| reason(ty))),
        _ => None,
    }
}

/// Writes one value of the type `ty` as JSON. `raw` is None for NULL.
pub(crate) fn write_one(
    ty: &Type,
    raw: Option<&[u8]>,
    shape: &Shape,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    let (shape, nullable) = plain(shape);
    let Some(raw) = raw else {
        if !nullable {
            return Err(NULL.into());
        }
        out.extend_from_slice(b"null");
        return Ok(());
    };
    if *ty == Type::RECORD_ARRAY {
        return record::write(raw, shape, out);
    }
    if let Some(text) = json_text(ty, raw) {
        let data = parse_json(shape, text?).map_err(|_| BAD_JSON)?;
        json::write_data(out, shape, &data);
        return Ok(());
    }
    if matches!(*ty, Type::TEXT | Type::VARCHAR) && matches!(shape, Shape::Text { .. }) {
        // The common case, without a copy.
        json::write_str(out, std::str::from_utf8(raw).map_err(|_| reason(ty))?);
        return Ok(());
    }
    json::write_value(out, &fitting(ty, raw, shape)?);
    Ok(())
}

/// One value of the type `ty` as checked data. `raw` is None for NULL.
pub(crate) fn data_of(ty: &Type, raw: Option<&[u8]>, shape: &Shape) -> Result<Data, String> {
    let (shape, nullable) = plain(shape);
    let Some(raw) = raw else {
        return if nullable {
            Ok(Data::Value(Value::Null))
        } else {
            Err(NULL.into())
        };
    };
    if *ty == Type::RECORD_ARRAY {
        return record::data(raw, shape);
    }
    if let Some(text) = json_text(ty, raw) {
        return parse_json(shape, text?).map_err(|_| BAD_JSON.into());
    }
    fitting(ty, raw, shape).map(Data::Value)
}

/// A single value that fits the type of its field.
fn fitting(ty: &Type, raw: &[u8], shape: &Shape) -> Result<Value, String> {
    let value = read(ty, raw).ok_or_else(|| reason(ty))?;
    match (shape, &value) {
        #[allow(clippy::cast_precision_loss)] // as Python does it
        (Shape::Float { .. }, Value::Int(n)) => return Ok(Value::Float(*n as f64)),
        (Shape::Choice(members), value) if members.contains(value) => {}
        (Shape::Float { .. }, Value::Float(_))
        | (Shape::Bool, Value::Bool(_))
        | (Shape::Int { .. }, Value::Int(_))
        | (
            Shape::Text { .. } | Shape::Date | Shape::DateTime | Shape::Uuid | Shape::Decimal,
            Value::Text(_),
        ) => {}
        _ => return Err("has another type than the field. Use a cast in the SQL".into()),
    }
    Ok(value)
}

fn reason(ty: &Type) -> String {
    format!("a value of the type {ty} cannot be used")
}

/// None for a type that is not supported, and for a value that JSON and Python
/// do not have, such as the date `infinity`.
fn read(ty: &Type, raw: &[u8]) -> Option<Value> {
    let text = match *ty {
        Type::BOOL => {
            return match raw {
                [0] => Some(Value::Bool(false)),
                [1] => Some(Value::Bool(true)),
                _ => None,
            };
        }
        Type::INT2 => return Some(Value::Int(i16::from_be_bytes(raw.try_into().ok()?).into())),
        Type::INT4 => return Some(Value::Int(i32::from_be_bytes(raw.try_into().ok()?).into())),
        Type::INT8 => return Some(Value::Int(i64::from_be_bytes(raw.try_into().ok()?))),
        Type::FLOAT4 => return float(f32::from_be_bytes(raw.try_into().ok()?).into()),
        Type::FLOAT8 => return float(f64::from_be_bytes(raw.try_into().ok()?)),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => utf8(raw)?,
        Type::UUID => text::uuid(raw)?,
        Type::DATE => text::date(raw)?,
        Type::TIMESTAMP => text::timestamp(raw, false)?,
        Type::TIMESTAMPTZ => text::timestamp(raw, true)?,
        Type::NUMERIC => text::numeric(raw)?,
        Type::JSON => utf8(raw)?,
        // Starts with the number of the format.
        Type::JSONB => utf8(raw.strip_prefix(&[1])?)?,
        _ => match ty.kind() {
            Family::Enum(_) => utf8(raw)?,
            Family::Domain(inner) => return read(inner, raw),
            _ => return None,
        },
    };
    Some(Value::Text(text.into()))
}

fn utf8(raw: &[u8]) -> Option<String> {
    String::from_utf8(raw.into()).ok()
}

fn float(n: f64) -> Option<Value> {
    n.is_finite().then_some(Value::Float(n))
}
