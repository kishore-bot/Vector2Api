//! Types of request data, compiled once at startup, and the check of one value.

use std::fmt::{Display, Write};
use std::sync::Arc;

use crate::formats::{is_date, is_date_time, is_decimal, is_uuid, parse_int};
use crate::{TextRule, Value};

/// Problems reported for one request.
pub const MAX_PROBLEMS: usize = 20;

/// The most UTF-8 bytes of any text, whatever its character limit. Python
/// refuses a character limit above 262,144, which is 4 bytes each: this ceiling.
pub const MAX_TEXT_BYTES: usize = 1 << 20;

#[derive(Debug, Clone)]
pub enum Type {
    Bool,
    Int {
        min: i64,
        max: i64,
    },
    Float {
        min: f64,
        max: f64,
    },
    /// UTF-8 text. Lengths count characters. Every text is also at most
    /// `MAX_TEXT_BYTES` bytes.
    Text {
        min_len: usize,
        max_len: usize,
        /// An e-mail address, a URL or a pattern.
        rule: Option<Arc<TextRule>>,
    },
    /// One of these values, all `Text` or all `Int`.
    Choice(Vec<Value>),
    /// `2026-12-20`
    Date,
    /// RFC 3339 with an offset: `2026-12-20T10:00:00Z`
    DateTime,
    Uuid,
    /// A decimal number written as text, so no digit is lost: `"12.50"`
    Decimal,
    /// Bytes written as base64url text. `max_len` counts the decoded bytes.
    Bytes {
        max_len: usize,
    },
    List {
        item: Box<Type>,
        min_len: usize,
        max_len: usize,
    },
    Object(Vec<Field>),
    /// A list of exactly these, each in its own place: `tuple[int, str]`.
    Tuple(Vec<Type>),
    /// Two or more types, one for each kind of JSON value (see `json_kind`).
    /// Python refuses a union with two members of one kind, so the JSON value
    /// always names the one member that reads it.
    Union(Vec<Type>),
    /// The type or `null`.
    Nullable(Box<Type>),
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: Box<str>,
    pub ty: Type,
    pub required: bool,
    /// The default as JSON. Written for a field that a stored value left out,
    /// as Python would fill it in.
    pub default: Option<Box<[u8]>>,
}

/// A request body that fits its type.
#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    Value(Value),
    List(Vec<Data>),
    /// In the order of the type's fields. `None` is a field that was left out.
    Object(Vec<Option<Data>>),
}

/// The part of a request that does not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Path,
    Query,
    Body,
    Header,
}

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Query => "query",
            Self::Body => "body",
            Self::Header => "header",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub place: Place,
    /// Such as `items[2].price`. Empty for the whole part.
    pub field: String,
    pub message: String,
}

pub(crate) type Checked = Result<Value, String>;

impl Type {
    /// Any 64-bit integer.
    pub const INT: Self = Self::Int {
        min: i64::MIN,
        max: i64::MAX,
    };

    /// The kind of JSON value this type reads: "bool", "number", "text",
    /// "list", "object" or "null".
    pub fn json_kind(&self) -> &'static str {
        match self.unwrapped() {
            Self::Bool => "bool",
            Self::Int { .. } | Self::Float { .. } => "number",
            Self::Choice(values) if matches!(values.first(), Some(Value::Int(_))) => "number",
            Self::Choice(_) | Self::Text { .. } | Self::Date | Self::DateTime | Self::Uuid => {
                "text"
            }
            Self::Decimal | Self::Bytes { .. } => "text",
            Self::List { .. } | Self::Tuple(_) => "list",
            Self::Object(_) => "object",
            Self::Union(_) => "union",
            Self::Nullable(_) => "null",
        }
    }

    pub fn unwrapped(&self) -> &Self {
        match self {
            Self::Nullable(inner) => inner.unwrapped(),
            other => other,
        }
    }

    pub(crate) fn expected(&self) -> String {
        match self.unwrapped() {
            Self::Bool => "must be true or false",
            Self::Int { .. } => "must be a whole number",
            Self::Float { .. } => "must be a number",
            Self::Text { .. } => "must be text",
            Self::Choice(values) => return one_of(values),
            Self::Date => "must be a date like 2026-12-20",
            Self::DateTime => "must be a time with an offset, like 2026-12-20T10:00:00Z",
            Self::Uuid => "must be a UUID",
            Self::Decimal => "must be a decimal number in quotes, like \"12.50\"",
            Self::Bytes { .. } => "must be bytes written as base64url text",
            Self::List { .. } | Self::Tuple(_) => "must be a list",
            Self::Object(_) => "must be an object",
            Self::Union(members) => return union_expected(members),
            Self::Nullable(_) => unreachable!("unwrapped"),
        }
        .into()
    }

    /// Reads a value from a path or a query string. Only for single values.
    pub fn parse_text(&self, text: &str) -> Checked {
        let read = match self.unwrapped() {
            Self::Bool => match text {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            Self::Float { .. } => match serde_json::from_str::<f64>(text) {
                Ok(number) => return self.check_float(number),
                Err(_) => None,
            },
            Self::Int { .. } | Self::Choice(_) if !self.takes_text() => match parse_int(text) {
                Some(number) => return self.check_int(number),
                None => None,
            },
            _ => return self.check_text(text),
        };
        read.ok_or_else(|| self.expected())
    }

    fn takes_text(&self) -> bool {
        match self.unwrapped() {
            Self::Choice(values) => matches!(values.first(), Some(Value::Text(_))),
            _ => false,
        }
    }

    pub(crate) fn check_int(&self, number: i64) -> Checked {
        match self.unwrapped() {
            Self::Int { min, max } => within(&number, min, max).map(|()| Value::Int(number)),
            Self::Float { .. } => self.check_float(number as f64),
            Self::Choice(values) => pick(values, |v| *v == Value::Int(number)),
            _ => Err(self.expected()),
        }
    }

    pub(crate) fn check_float(&self, number: f64) -> Checked {
        match self.unwrapped() {
            Self::Float { min, max } => within(&number, min, max).map(|()| Value::Float(number)),
            _ => Err(self.expected()),
        }
    }

    pub(crate) fn check_text(&self, text: &str) -> Checked {
        let fits = match self.unwrapped() {
            Self::Text {
                min_len,
                max_len,
                rule,
            } => {
                // Length counts characters. The byte limit is a separate ceiling.
                length(text.chars().count(), *min_len, *max_len, "characters")?;
                if text.len() > MAX_TEXT_BYTES {
                    return Err(format!("must have at most {MAX_TEXT_BYTES} bytes in UTF-8"));
                }
                if let Some(rule) = rule {
                    rule.check(text)?;
                }
                true
            }
            Self::Choice(values) => {
                return pick(values, |v| matches!(v, Value::Text(t) if **t == *text));
            }
            Self::Date => is_date(text.as_bytes()),
            Self::DateTime => is_date_time(text.as_bytes()),
            Self::Uuid => is_uuid(text.as_bytes()),
            Self::Decimal => is_decimal(text.as_bytes()),
            Self::Bytes { max_len } => match crate::base64url::decoded_len(text) {
                Some(len) => {
                    length(len, 0, *max_len, "bytes")?;
                    true
                }
                None => false,
            },
            _ => false,
        };
        if fits {
            Ok(Value::Text(text.into()))
        } else {
            Err(self.expected())
        }
    }
}

/// `must be a whole number or text`, from the members of a union.
fn union_expected(members: &[Type]) -> String {
    let parts: Vec<String> = members
        .iter()
        .map(|member| member.expected().trim_start_matches("must be ").to_string())
        .collect();
    format!("must be {}", parts.join(" or "))
}

pub fn data_kind(data: &Data) -> &'static str {
    match data {
        Data::Value(Value::Null) => "null",
        Data::Value(Value::Bool(_)) => "bool",
        Data::Value(Value::Int(_) | Value::Float(_)) => "number",
        Data::Value(Value::Text(_)) => "text",
        Data::List(_) => "list",
        Data::Object(_) => "object",
    }
}

fn pick(values: &[Value], wanted: impl Fn(&Value) -> bool) -> Checked {
    values
        .iter()
        .find(|v| wanted(v))
        .cloned()
        .ok_or_else(|| one_of(values))
}

fn one_of(values: &[Value]) -> String {
    let mut message = String::from("must be one of: ");
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            message.push_str(", ");
        }
        let _ = match value {
            Value::Int(n) => write!(message, "{n}"),
            Value::Text(text) => write!(message, "{text}"),
            other => write!(message, "{other:?}"),
        };
    }
    message
}

fn within<T: PartialOrd + Display>(number: &T, min: &T, max: &T) -> Result<(), String> {
    if number < min {
        Err(format!("must be at least {min}"))
    } else if number > max {
        Err(format!("must be at most {max}"))
    } else {
        Ok(())
    }
}

/// `1 item`, `2 items`.
fn counted(count: usize, unit: &str) -> String {
    let one = unit.strip_suffix('s').filter(|_| count == 1);
    format!("{count} {}", one.unwrap_or(unit))
}

pub(crate) fn length(len: usize, min: usize, max: usize, unit: &str) -> Result<(), String> {
    if len < min {
        Err(format!("must have at least {}", counted(min, unit)))
    } else if len > max {
        Err(format!("must have at most {}", counted(max, unit)))
    } else {
        Ok(())
    }
}
