use tokio_postgres::types::{FromSql, Kind as Family, Type};
use tokio_postgres::{Column, Row};
use v2_core::schema::Type as Shape;
use v2_core::{Value, json, parse_json};

use crate::{Error, text};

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
            Ok(Some(Raw(raw))) => read(about.type_(), raw).ok_or_else(|| failed(reason(about))),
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
        let failed = |message: &str| Error::Column {
            name: about.name().into(),
            message: message.into(),
        };
        let raw = match row.try_get::<_, Option<Raw<'_>>>(column) {
            Ok(Some(Raw(raw))) => raw,
            Ok(None) if matches!(shape, Shape::Nullable(_)) => {
                out.extend_from_slice(b"null");
                return Ok(());
            }
            Ok(None) => return Err(failed("is NULL, but the field has no `| None`")),
            Err(_) => return Err(failed("cannot be read")),
        };
        let shape = match shape {
            Shape::Nullable(inner) => inner,
            shape => shape,
        };
        let ty = about.type_();
        if matches!(*ty, Type::JSON | Type::JSONB) {
            let text = if *ty == Type::JSONB {
                raw.strip_prefix(&[1])
                    .ok_or_else(|| failed(&reason(about)))?
            } else {
                raw
            };
            let data =
                parse_json(shape, text).map_err(|_| failed("the JSON does not fit the type"))?;
            json::write_data(out, shape, &data);
            return Ok(());
        }
        if matches!(*ty, Type::TEXT | Type::VARCHAR) && matches!(shape, Shape::Text { .. }) {
            // The common case, without a copy.
            let text = std::str::from_utf8(raw).map_err(|_| failed(&reason(about)))?;
            json::write_str(out, text);
            return Ok(());
        }
        let value = read(ty, raw).ok_or_else(|| failed(&reason(about)))?;
        let fits = match (shape, &value) {
            (Shape::Choice(members), value) => members.contains(value),
            (Shape::Float { .. }, Value::Float(_) | Value::Int(_))
            | (Shape::Bool, Value::Bool(_))
            | (Shape::Int { .. }, Value::Int(_))
            | (
                Shape::Text { .. } | Shape::Date | Shape::DateTime | Shape::Uuid | Shape::Decimal,
                Value::Text(_),
            ) => true,
            _ => false,
        };
        if !fits {
            return Err(failed(
                "has another type than the field. Use a cast in the SQL",
            ));
        }
        match value {
            #[allow(clippy::cast_precision_loss)] // as Python does it
            Value::Int(n) if matches!(shape, Shape::Float { .. }) => {
                json::write_value(out, &Value::Float(n as f64));
            }
            value => json::write_value(out, &value),
        }
        Ok(())
    }
}

fn reason(column: &Column) -> String {
    format!("a value of the type {} cannot be used", column.type_())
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
