//! Strict query string parsing. Unknown, repeated, badly encoded or
//! out-of-range parameters are refused instead of guessed at.

use std::borrow::Cow;

use crate::Value;
use crate::schema::{MAX_PROBLEMS, Place, Problem, Type, shorten};

/// Longest query string accepted, in bytes.
pub const MAX_QUERY: usize = 1024;

/// One value in a path or a query string.
#[derive(Debug, Clone)]
pub struct Param {
    name: Box<str>,
    ty: Type,
    default: Option<Value>,
}

impl Param {
    /// `ty` must be a single value, not a list or an object.
    pub fn new(name: &str, ty: Type) -> Self {
        Self {
            name: name.into(),
            ty,
            default: None,
        }
    }

    /// An integer from `min` to `max`, written without leading zeros.
    pub fn int(name: &str, min: i64, max: i64) -> Self {
        Self::new(name, Type::Int { min, max })
    }

    /// UTF-8 text of at most `max_len` bytes.
    pub fn text(name: &str, max_len: usize) -> Self {
        let min_len = 0;
        Self::new(name, Type::Text { min_len, max_len })
    }

    /// Makes the parameter optional. Without a default it is required.
    pub fn or(mut self, default: Value) -> Self {
        self.default = Some(default);
        self
    }

    pub(crate) fn parse(&self, place: Place, text: &str) -> Result<Value, Problem> {
        self.ty.parse_text(text).map_err(|message| Problem {
            place,
            field: self.name.to_string(),
            message,
        })
    }
}

/// Ordered parameters. Parsed arguments come back in the same order.
#[derive(Debug, Clone, Default)]
pub struct QuerySchema {
    params: Vec<Param>,
}

impl QuerySchema {
    pub fn new(params: Vec<Param>) -> Self {
        Self { params }
    }

    pub fn parse(&self, raw: &str) -> Result<Vec<Value>, Vec<Problem>> {
        let problem = |field: &str, message: &str| Problem {
            place: Place::Query,
            field: field.into(),
            message: message.into(),
        };
        if raw.len() > MAX_QUERY {
            return Err(vec![problem("", "is too long")]);
        }
        let mut problems = Vec::new();
        let mut args: Vec<Option<Value>> = vec![None; self.params.len()];
        for pair in raw.split('&').filter(|_| !raw.is_empty()) {
            let decoded = pair
                .split_once('=')
                .and_then(|(name, value)| Some((percent_decode(name)?, percent_decode(value)?)));
            let Some((name, value)) = decoded else {
                return Err(vec![problem("", "is not written as name=value&name=value")]);
            };
            let Some(index) = self.params.iter().position(|p| *p.name == *name) else {
                problems.push(problem(&shorten(&name), "is not a known parameter"));
                continue;
            };
            if args[index].is_some() {
                problems.push(problem(&name, "is given twice"));
                continue;
            }
            args[index] = Some(
                self.params[index]
                    .parse(Place::Query, &value)
                    .unwrap_or_else(|p| {
                        problems.push(p);
                        Value::Null
                    }),
            );
        }
        let args = args
            .into_iter()
            .zip(&self.params)
            .map(|(arg, param)| {
                arg.or_else(|| param.default.clone()).unwrap_or_else(|| {
                    problems.push(problem(&param.name, "is required"));
                    Value::Null
                })
            })
            .collect();
        problems.truncate(MAX_PROBLEMS);
        if problems.is_empty() {
            Ok(args)
        } else {
            Err(problems)
        }
    }
}

/// Decodes `%XX` and requires valid UTF-8. `+` stays a plus sign.
pub(crate) fn percent_decode(input: &str) -> Option<Cow<'_, str>> {
    if !input.contains('%') {
        return Some(Cow::Borrowed(input));
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |at: usize| (*bytes.get(at)? as char).to_digit(16);
            out.push((hex(i + 1)? * 16 + hex(i + 2)?) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().map(Cow::Owned)
}
