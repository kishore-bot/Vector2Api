//! Reads the values of an argument or of the catalog and the plans. Each reader
//! names the function that asked, so a wrong value gives a message with its place.

use std::sync::Arc;

use v2_sdk::Val;

use crate::datum::Datum;
use crate::error::{Error, Res};

/// Deeper nesting is refused. A plan is a tree of a few levels.
pub const MAX_DEPTH: usize = 64;
/// Longer lists are refused.
pub const MAX_LIST: usize = 100_000;

/// A variant: TEXT for a unit variant, or a LIST that starts with its name.
pub fn variant<'a>(raw: &'a Val, at: &str) -> Res<(&'a str, &'a [Val])> {
    match raw {
        Val::Text(name) => Ok((name.as_str(), &[])),
        Val::List(items) => match items.split_first() {
            Some((Val::Text(name), rest)) => Ok((name.as_str(), rest)),
            Some(_) => Err(Error::new(at, "a variant must start with its name as text")),
            None => Err(Error::new(at, "an empty list is not a variant; write its name")),
        },
        _ => Err(Error::new(at, "expected the name of a variant, or a list that starts with it")),
    }
}

/// The fields of a variant or of a struct: exactly `count` values.
pub fn parts<'a>(rest: &'a [Val], count: usize, at: &str) -> Res<&'a [Val]> {
    if rest.len() == count {
        Ok(rest)
    } else {
        Err(Error::new(at, format!("expected {count} fields here, found {}", rest.len())))
    }
}

/// A struct: a LIST with exactly `count` fields, in their order.
pub fn fields<'a>(raw: &'a Val, count: usize, at: &str) -> Res<&'a [Val]> {
    parts(list(raw, at)?, count, at)
}

/// A LIST, not longer than [`MAX_LIST`].
pub fn list<'a>(raw: &'a Val, at: &str) -> Res<&'a [Val]> {
    match raw {
        Val::List(items) if items.len() <= MAX_LIST => Ok(items),
        Val::List(items) => Err(Error::new(
            at,
            format!("a list of {} items is too long; the limit is {MAX_LIST}", items.len()),
        )),
        _ => Err(Error::new(at, "expected a list")),
    }
}

pub fn int(raw: &Val, at: &str) -> Res<i64> {
    match raw {
        Val::Int(value) => Ok(*value),
        _ => Err(Error::new(at, "expected a whole number (INT)")),
    }
}

/// An id: a whole number that fits in 16 bits.
pub fn id(raw: &Val, at: &str) -> Res<u16> {
    let value = int(raw, at)?;
    u16::try_from(value).map_err(|_| Error::new(at, format!("id {value} is out of range")))
}

pub fn ids(raw: &Val, at: &str) -> Res<Vec<u16>> {
    list(raw, at)?.iter().map(|item| id(item, at)).collect()
}

pub fn text<'a>(raw: &'a Val, at: &str) -> Res<&'a str> {
    match raw {
        Val::Text(value) => Ok(value.as_str()),
        _ => Err(Error::new(at, "expected a text (TEXT)")),
    }
}

pub fn boolean(raw: &Val, at: &str) -> Res<bool> {
    match raw {
        Val::Bool(value) => Ok(*value),
        _ => Err(Error::new(at, "expected true or false (BOOL)")),
    }
}

/// An option: NULL is `None`, anything else is the value.
pub fn option(raw: &Val) -> Option<&Val> {
    match raw {
        Val::Null => None,
        other => Some(other),
    }
}

/// A value of any kind. A LIST is a typed value: `["time", INT]`, `["span", INT]` or `["list", ...]`.
pub fn datum(raw: &Val, at: &str, depth: usize) -> Res<Datum> {
    if depth > MAX_DEPTH {
        return Err(Error::new(at, "a value is nested too deeply"));
    }
    Ok(match raw {
        Val::Null => Datum::Null,
        Val::Bool(value) => Datum::Bool(*value),
        Val::Int(value) => Datum::Int(*value),
        Val::Float(value) => Datum::Float(*value),
        Val::Text(value) => Datum::Text(Arc::from(value.as_str())),
        Val::Bytes(value) => Datum::Bytes(Arc::from(value.as_slice())),
        Val::List(items) => tagged(items, at, depth)?,
    })
}

fn tagged(items: &[Val], at: &str, depth: usize) -> Res<Datum> {
    if items.len() > MAX_LIST {
        return Err(Error::new(at, "a typed value has too many cells"));
    }
    let Some((tag, rest)) = items.split_first() else {
        return Err(Error::new(at, "a typed value needs its tag first"));
    };
    match tag {
        Val::Text(name) if name == "time" => {
            let micros = &parts(rest, 1, at)?[0];
            Ok(Datum::Time(int(micros, at)?))
        }
        Val::Text(name) if name == "span" => {
            let micros = &parts(rest, 1, at)?[0];
            Ok(Datum::Duration(int(micros, at)?))
        }
        Val::Text(name) if name == "list" => {
            let mut out = Vec::with_capacity(rest.len());
            for item in rest {
                out.push(datum(item, at, depth + 1)?);
            }
            Ok(Datum::List(out.into()))
        }
        _ => Err(Error::new(at, "a LIST value must start with \"time\", \"span\" or \"list\"")),
    }
}
