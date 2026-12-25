//! Values on their way into a statement. PostgreSQL says which type each place
//! has, and a value that does not fit is an error, never a changed value.

use std::error::Error as StdError;

use bytes::{BufMut, BytesMut};
use tokio_postgres::types::{Format, IsNull, Kind, ToSql, Type, to_sql_checked};
use v2_core::Value;

use crate::Error;

/// A value for `$1`, `$2`, and so on.
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    One(Value),
    /// For `= ANY($1)`.
    List(Vec<Value>),
}

impl<T: Into<Value>> From<T> for Param {
    fn from(value: T) -> Self {
        Self::One(value.into())
    }
}

/// A value in the form that goes over the network.
#[derive(Debug, PartialEq)]
pub(crate) enum Wire<'a> {
    Null,
    Bool(bool),
    Int2(i16),
    Int4(i32),
    Int8(i64),
    Float4(f32),
    Float8(f64),
    /// PostgreSQL reads the text, so a date, a UUID or a decimal number keeps
    /// every digit.
    Text(&'a str),
    Made(String),
}

/// Integers up to here are exact in a `f64` and a `f32`.
const EXACT_F64: u64 = 1 << 53;
const EXACT_F32: u64 = 1 << 24;

/// Pairs the values with the types that the statement expects.
pub(crate) fn bind<'a>(params: &'a [Param], types: &[Type]) -> Result<Vec<Wire<'a>>, Error> {
    if params.len() != types.len() {
        return Err(Error::Param {
            place: params.len().min(types.len()) + 1,
            message: format!(
                "the statement has {} places, but {} values were given",
                types.len(),
                params.len()
            ),
        });
    }
    params
        .iter()
        .zip(types)
        .enumerate()
        .map(|(i, (param, ty))| {
            let wire = match param {
                Param::One(value) => one(value, ty),
                Param::List(values) => list(values, ty),
            };
            wire.map_err(|message| {
                if has_zero_byte(param) {
                    Error::Unstorable {
                        place: i + 1,
                        message,
                    }
                } else {
                    Error::Param {
                        place: i + 1,
                        message,
                    }
                }
            })
        })
        .collect()
}

/// Whether a value holds a text with a zero byte, which PostgreSQL cannot store.
fn has_zero_byte(param: &Param) -> bool {
    let holds = |value: &Value| matches!(value, Value::Text(text) if text.contains('\0'));
    match param {
        Param::One(value) => holds(value),
        Param::List(values) => values.iter().any(holds),
    }
}

fn one<'a>(value: &'a Value, ty: &Type) -> Result<Wire<'a>, String> {
    // A domain is a type with extra checks, and the server does those.
    if let Kind::Domain(inner) = ty.kind() {
        return one(value, inner);
    }
    let wrong = |what: &str| Err(format!("{what} does not suit the type {ty}"));
    let too_large = || format!("the number is too large for the type {ty}");
    match value {
        Value::Null => Ok(Wire::Null),
        Value::Bool(flag) if *ty == Type::BOOL => Ok(Wire::Bool(*flag)),
        Value::Bool(_) => wrong("a bool"),
        Value::Int(n) => match *ty {
            Type::INT2 => i16::try_from(*n).map(Wire::Int2).map_err(|_| too_large()),
            Type::INT4 => i32::try_from(*n).map(Wire::Int4).map_err(|_| too_large()),
            Type::INT8 => Ok(Wire::Int8(*n)),
            Type::NUMERIC => Ok(Wire::Made(n.to_string())),
            #[allow(clippy::cast_precision_loss)] // exact up to the limit
            Type::FLOAT8 if n.unsigned_abs() <= EXACT_F64 => Ok(Wire::Float8(*n as f64)),
            #[allow(clippy::cast_precision_loss)]
            Type::FLOAT4 if n.unsigned_abs() <= EXACT_F32 => Ok(Wire::Float4(*n as f32)),
            Type::FLOAT4 | Type::FLOAT8 => Err(too_large()),
            _ => wrong("an integer"),
        },
        Value::Float(n) => match *ty {
            Type::FLOAT8 => Ok(Wire::Float8(*n)),
            Type::FLOAT4 => {
                #[allow(clippy::cast_possible_truncation)] // a `real` is less exact
                let short = *n as f32;
                if short.is_finite() || !n.is_finite() {
                    Ok(Wire::Float4(short))
                } else {
                    Err(too_large())
                }
            }
            Type::NUMERIC if n.is_finite() => Ok(Wire::Made(n.to_string())),
            _ => wrong("a float"),
        },
        Value::Text(text) => match *ty {
            // "5" for a number is a mistake in the program, so say so.
            Type::BOOL
            | Type::INT2
            | Type::INT4
            | Type::INT8
            | Type::FLOAT4
            | Type::FLOAT8
            | Type::OID => wrong("a text"),
            _ if matches!(ty.kind(), Kind::Array(_)) => wrong("a text"),
            _ if text.contains('\0') => {
                Err("PostgreSQL cannot store a text with a zero byte".into())
            }
            _ => Ok(Wire::Text(text)),
        },
    }
}

/// An array, written the way PostgreSQL reads it: `{"a","b\"c",NULL}`.
fn list<'a>(values: &'a [Value], ty: &Type) -> Result<Wire<'a>, String> {
    let Kind::Array(item) = ty.kind() else {
        return Err(format!("a list does not suit the type {ty}"));
    };
    if *item == Type::BOX {
        return Err(format!("a list does not suit the type {ty}")); // splits at `;`
    }
    let mut out = String::from("{");
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match one(value, item)? {
            Wire::Null => out.push_str("NULL"),
            Wire::Bool(flag) => out.push(if flag { 't' } else { 'f' }),
            Wire::Int2(n) => out.push_str(&n.to_string()),
            Wire::Int4(n) => out.push_str(&n.to_string()),
            Wire::Int8(n) => out.push_str(&n.to_string()),
            Wire::Float4(n) => out.push_str(&n.to_string()),
            Wire::Float8(n) => out.push_str(&n.to_string()),
            Wire::Text(text) => quote(&mut out, text),
            Wire::Made(text) => out.push_str(&text),
        }
    }
    out.push('}');
    Ok(Wire::Made(out))
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

impl ToSql for Wire<'_> {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
        match self {
            Self::Null => return Ok(IsNull::Yes),
            Self::Bool(flag) => out.put_u8((*flag).into()),
            Self::Int2(n) => out.put_i16(*n),
            Self::Int4(n) => out.put_i32(*n),
            Self::Int8(n) => out.put_i64(*n),
            Self::Float4(n) => out.put_f32(*n),
            Self::Float8(n) => out.put_f64(*n),
            Self::Text(text) => out.put_slice(text.as_bytes()),
            Self::Made(text) => out.put_slice(text.as_bytes()),
        }
        Ok(IsNull::No)
    }

    /// `bind` has looked at the type already.
    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        match self {
            Self::Text(_) | Self::Made(_) => Format::Text,
            _ => Format::Binary,
        }
    }

    to_sql_checked!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_byte_in_a_text_is_the_clients_bad_request() {
        let one = [Param::One(Value::Text("a\0b".into()))];
        let list = [Param::List(vec![Value::Text("a\0b".into())])];
        let results = [bind(&one, &[Type::TEXT]), bind(&list, &[Type::TEXT_ARRAY])];
        for result in results {
            let error = result.unwrap_err();
            assert!(
                matches!(v2_core::Error::from(&error), v2_core::Error::BadRequest),
                "{error:?}"
            );
        }
    }
}
