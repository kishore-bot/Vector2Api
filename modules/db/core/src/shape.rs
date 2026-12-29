//! The shape of a JSON field, from its type hint: `list[str]`, `list[Line]`.
//!
//! The one form that a driver gets and gives back for such a field is the text
//! of its document. The engine's values are turned into it here, once for every
//! database, and back again for Python. A record travels as the list of its
//! values in the order of its fields; in the document it is an object with their
//! names, written as the engine writes it.

use std::sync::Arc;

use v2_schema::json::{write_data, write_str, write_value};
use v2_schema::{Data, MAX_TEXT_BYTES, Type, Value, micros, parse_json};

use crate::datum::Datum;
use crate::driver::Fault;
use crate::json::time_text;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Bool,
    Int,
    Float,
    Text,
    Date,
    TimeOfDay,
    Duration,
    Time,
    Uuid,
    Decimal,
    /// The value or nothing.
    Optional(Box<Self>),
    List(Box<Self>),
    /// The fields in their order.
    Record(Vec<(Box<str>, Self)>),
}

/// A shape with the type that the schema reader reads a document by.
#[derive(Debug)]
pub struct Shape {
    node: Node,
    ty: Type,
    /// The class of the model, for the messages. Empty until the catalog says it.
    model: Box<str>,
}

impl PartialEq for Shape {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

impl Eq for Shape {}

/// What is wrong, and the path to it inside the value.
type Wrong = (String, &'static str);

/// Exact up to 2^53: the largest whole number that a float keeps.
const EXACT: u64 = 1 << 53;

impl Node {
    /// Whether a value of this shape can stand where `other` is wanted: the
    /// same parts, and `other` may allow nothing where this one does not.
    #[must_use]
    pub fn fits(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Optional(mine), Self::Optional(wanted)) => mine.fits(wanted),
            (mine, Self::Optional(wanted)) => mine.fits(wanted),
            (Self::List(mine), Self::List(wanted)) => mine.fits(wanted),
            (Self::Record(mine), Self::Record(wanted)) => {
                mine.len() == wanted.len()
                    && mine.iter().zip(wanted).all(|((name, mine), (other, wanted))| name == other && mine.fits(wanted))
            }
            (mine, wanted) => mine == wanted,
        }
    }

    fn ty(&self) -> Type {
        match self {
            Self::Bool => Type::Bool,
            Self::Int => Type::INT,
            Self::Float => Type::Float { min: f64::MIN, max: f64::MAX },
            Self::Text => Type::Text { min_len: 0, max_len: usize::MAX, rule: None },
            Self::Date => Type::Date,
            Self::TimeOfDay => Type::Time,
            Self::Duration => Type::Duration { min: i64::MIN, max: i64::MAX },
            Self::Time => Type::DateTime,
            Self::Uuid => Type::Uuid,
            Self::Decimal => Type::Decimal,
            Self::Optional(inner) => Type::Nullable(Box::new(inner.ty())),
            Self::List(item) => Type::List { item: Box::new(item.ty()), min_len: 0, max_len: usize::MAX, unique: false },
            Self::Record(members) => Type::Object(
                members
                    .iter()
                    .map(|(name, node)| {
                        let optional = matches!(node, Self::Optional(_));
                        v2_schema::Field {
                            name: name.clone(),
                            ty: node.ty(),
                            required: !optional,
                            // The engine writes a value that may be nothing as `null`.
                            default: optional.then(|| Box::from(&b"null"[..])),
                        }
                    })
                    .collect(),
            ),
        }
    }
}

impl Shape {
    #[must_use]
    pub fn new(node: Node) -> Self {
        let ty = node.ty();
        Self { node, ty, model: "".into() }
    }

    /// Says which model has this field.
    pub(crate) fn name_model(&mut self, model: &str) {
        self.model = model.into();
    }

    #[must_use]
    pub const fn node(&self) -> &Node {
        &self.node
    }

    /// The value of a field as the driver gets it: its document, or nothing.
    ///
    /// # Errors
    /// The value does not have the shape; the text names the field and the place.
    pub fn document(&self, value: &Datum, field: &str) -> Result<Datum, Fault> {
        if value.is_null() {
            return Ok(Datum::Null);
        }
        let mut out = Vec::new();
        self.write(value, field, &mut out)?;
        String::from_utf8(out)
            .map(|text| Datum::Text(text.into()))
            .map_err(|_| Fault::Broken(format!("field \"{field}\": a document is not text")))
    }

    /// The document of a value, written after what is in `out`.
    ///
    /// # Errors
    /// As [`Shape::document`].
    pub fn write(&self, value: &Datum, field: &str, out: &mut Vec<u8>) -> Result<(), Fault> {
        write(&self.node, value, out)
            .map_err(|(path, why)| Fault::Form(format!("field \"{field}{path}\" {why}")))
    }

    /// The values of a stored document, records in the order of their fields.
    ///
    /// # Errors
    /// The stored document does not have the shape.
    pub fn cells(&self, document: &str, field: &str) -> Result<Datum, Fault> {
        cells(&self.node, self.read(document, field)?)
            .ok_or_else(|| self.stored(field, "", "does not fit its type"))
    }

    /// A stored document written again as the engine writes it: a database may
    /// keep it with other spaces and another order of the names.
    ///
    /// # Errors
    /// As [`Shape::cells`].
    pub fn rewrite(&self, document: &str, field: &str, out: &mut Vec<u8>) -> Result<(), Fault> {
        write_data(out, &self.ty, &self.read(document, field)?);
        Ok(())
    }

    fn read(&self, document: &str, field: &str) -> Result<Data, Fault> {
        parse_json(&self.ty, document.as_bytes()).map_err(|problems| {
            let first = problems.first();
            let path = first.map_or("", |problem| problem.field.as_str());
            self.stored(field, path, first.map_or("does not fit its type", |problem| problem.message.as_str()))
        })
    }

    /// A stored document that does not fit is trouble of the data, not of the client.
    fn stored(&self, field: &str, path: &str, why: &str) -> Fault {
        let dot = if path.is_empty() || path.starts_with('[') { "" } else { "." };
        let of = if self.model.is_empty() { "" } else { "." };
        Fault::Broken(format!(
            "the stored JSON of field \"{}{of}{field}{dot}{path}\" {why}. A row stored before the class changed \
             needs a value for it: give old rows one, or make the field optional",
            self.model
        ))
    }
}

fn write(node: &Node, value: &Datum, out: &mut Vec<u8>) -> Result<(), Wrong> {
    let wrong = |why| Err((String::new(), why));
    match (node, value) {
        (Node::Optional(_), Datum::Null) => out.extend_from_slice(b"null"),
        (Node::Optional(inner), value) => return write(inner, value, out),
        (_, Datum::Null) => return wrong("is empty; it must have a value"),
        (Node::Bool, Datum::Bool(flag)) => write_value(out, &Value::Bool(*flag)),
        (Node::Int, Datum::Int(number)) => write_value(out, &Value::Int(*number)),
        (Node::Float, Datum::Float(number)) if number.is_finite() => write_value(out, &Value::Float(*number)),
        (Node::Float, Datum::Int(number)) if number.unsigned_abs() <= EXACT => {
            #[allow(clippy::cast_precision_loss)]
            write_value(out, &Value::Float(*number as f64));
        }
        (Node::Text, Datum::Text(text)) => {
            // PostgreSQL cannot keep a zero byte, and in JSON it would hide as \u0000.
            if text.contains('\0') {
                return wrong("has a zero byte, which cannot be stored");
            }
            if text.len() > MAX_TEXT_BYTES {
                return wrong("is a text of more than 1 MiB");
            }
            write_str(out, text);
        }
        (Node::Date, Datum::Text(text)) => checked(&Type::Date, text, "must be a date like 2026-12-20", out)?,
        (Node::TimeOfDay, Datum::Text(text)) => match v2_schema::time_of_day(text) {
            Some(micros) => write_str(out, &v2_schema::time_text(micros)),
            None => return wrong(v2_schema::NOT_A_TIME),
        },
        (Node::Duration, Datum::Duration(micros)) => write_str(out, &v2_schema::duration_text(*micros)),
        (Node::Uuid, Datum::Text(text)) => checked(&Type::Uuid, text, "must be a UUID", out)?,
        (Node::Decimal, Datum::Text(text)) => checked(&Type::Decimal, text, DECIMAL, out)?,
        (Node::Decimal, Datum::Int(number)) => write_str(out, &number.to_string()),
        (Node::Decimal, Datum::Float(number)) if number.is_finite() => {
            checked(&Type::Decimal, &number.to_string(), DECIMAL, out)?;
        }
        (Node::Time, Datum::Time(moment)) => match time_text(*moment) {
            Ok(text) => write_str(out, &text),
            Err(_) => return wrong("is a time outside the years 1 to 9999"),
        },
        (Node::List(item), Datum::List(items)) => {
            out.push(b'[');
            for (index, value) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write(item, value, out).map_err(|(path, why)| (format!("[{index}]{path}"), why))?;
            }
            out.push(b']');
        }
        (Node::Record(members), Datum::List(values)) if members.len() == values.len() => {
            out.push(b'{');
            for (index, ((name, node), value)) in members.iter().zip(values.iter()).enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_str(out, name);
                out.push(b':');
                write(node, value, out).map_err(|(path, why)| (format!(".{name}{path}"), why))?;
            }
            out.push(b'}');
        }
        _ => return wrong("does not have the form of its type"),
    }
    Ok(())
}

const DECIMAL: &str = "must be a plain decimal number of at most 40 characters, such as 1000.50";

/// A text that has its own spelling, checked so that it can be read back.
fn checked(ty: &Type, text: &str, why: &'static str, out: &mut Vec<u8>) -> Result<(), Wrong> {
    ty.parse_text(text).map_err(|_| (String::new(), why))?;
    write_str(out, text);
    Ok(())
}

/// What the schema read, as values. None when it is not of this shape.
fn cells(node: &Node, data: Data) -> Option<Datum> {
    Some(match (node, data) {
        (_, Data::Value(Value::Null)) => Datum::Null,
        (Node::Optional(inner), data) => return cells(inner, data),
        (_, Data::Value(Value::Bool(flag))) => Datum::Bool(flag),
        (_, Data::Value(Value::Int(number))) => Datum::Int(number),
        (_, Data::Value(Value::Float(number))) => Datum::Float(number),
        (Node::Time, Data::Value(Value::Text(text))) => Datum::Time(micros(&text)?),
        (Node::Duration, Data::Value(Value::Text(text))) => Datum::Duration(v2_schema::parse_duration(&text).ok()?),
        (_, Data::Value(Value::Text(text))) => Datum::Text(Arc::from(&*text)),
        (Node::List(item), Data::List(items)) => {
            Datum::List(items.into_iter().map(|data| cells(item, data)).collect::<Option<Vec<_>>>()?.into())
        }
        (Node::Record(members), Data::Object(values)) => Datum::List(
            members
                .iter()
                .zip(values)
                .map(|((_, node), data)| data.map_or(Some(Datum::Null), |data| cells(node, data)))
                .collect::<Option<Vec<_>>>()?
                .into(),
        ),
        _ => return None,
    })
}
