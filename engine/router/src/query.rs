//! Strict query string parsing. Unknown, repeated, badly encoded or
//! out-of-range parameters are refused instead of guessed at.

use std::borrow::Cow;

use http::HeaderMap;
use v2_schema::{Data, Fault, MAX_PROBLEMS, Place, Problem, shorten};

use crate::cells::{finish, take};
use crate::head;
use crate::param::{Origin, Param};

/// Longest query string accepted, in bytes, before decoding. Stated in the error.
pub const MAX_QUERY: usize = 1024;

/// Ordered parameters. Parsed arguments come back in the same order.
#[derive(Debug, Clone, Default)]
pub struct QuerySchema {
    params: Vec<Param>,
    /// Some parameter is a header or a cookie.
    head: bool,
    /// Some parameter is a filter class.
    grouped: bool,
    /// How many values are collected: one for each parameter, one for each
    /// field of a filter class.
    cells: usize,
}

impl QuerySchema {
    pub fn new(params: Vec<Param>) -> Self {
        let head = params.iter().any(|one| matches!(one.origin, Origin::Header(_) | Origin::Cookie));
        let cells = params.iter().map(width).sum();
        let grouped = params.iter().any(|one| matches!(one.origin, Origin::Group(_)));
        Self { params, head, grouped, cells }
    }

    /// The header and cookie parameters.
    pub fn head(&self) -> impl Iterator<Item = &Param> {
        let params = if self.head { &self.params[..] } else { &[] };
        params.iter().filter(|one| matches!(one.origin, Origin::Header(_) | Origin::Cookie))
    }

    pub fn has_head(&self) -> bool {
        self.head
    }

    pub fn parse(&self, raw: &str, headers: &HeaderMap) -> Result<Vec<Data>, Vec<Problem>> {
        let problem = |field: &str, rule: &'static str, message: &str| {
            Problem::new(Place::Query, field, Fault::new(rule, message))
        };
        if raw.len() > MAX_QUERY {
            return Err(vec![problem(
                "",
                "form",
                "is too long: a query string may have at most 1024 bytes",
            )]);
        }
        let mut problems = Vec::new();
        let mut cells: Vec<Option<Data>> = vec![None; self.cells];
        for pair in raw.split('&').filter(|_| !raw.is_empty()) {
            let decoded = pair
                .split_once('=')
                .and_then(|(name, value)| Some((query_decode(name)?, query_decode(value)?)));
            let Some((name, value)) = decoded else {
                let message = "is not written as name=value&name=value";
                return Err(vec![problem("", "form", message)]);
            };
            let Some((param, at)) = self.named(&name) else {
                problems.push(problem(&shorten(&name), "unknown", "is not a known parameter"));
                continue;
            };
            take(param, &mut cells[at], Place::Query, &value, &mut problems);
        }
        if self.head {
            let mut at = 0;
            for param in &self.params {
                head::read(param, &mut cells[at], headers, &mut problems);
                at += width(param);
            }
        }
        // Without a filter class each cell is an argument, in the same place.
        if !self.grouped {
            let args = cells
                .into_iter()
                .zip(&self.params)
                .map(|(cell, param)| finish(param, cell, place(param), &mut problems))
                .collect();
            return done(args, problems);
        }
        let mut cells = cells.into_iter();
        let mut args = Vec::with_capacity(self.params.len());
        for param in &self.params {
            args.push(match &param.origin {
                Origin::Group(members) => {
                    let fields = members.iter().map(|member| {
                        let found = cells.next().flatten();
                        match found {
                            None if !member.required() => None,
                            found => Some(finish(member, found, Place::Query, &mut problems)),
                        }
                    });
                    Data::Object(fields.collect())
                }
                _ => finish(param, cells.next().flatten(), place(param), &mut problems),
            });
        }
        done(args, problems)
    }

    /// The parameter that a name of the query belongs to, and its cell.
    fn named(&self, name: &str) -> Option<(&Param, usize)> {
        let mut at = 0;
        for param in &self.params {
            match &param.origin {
                Origin::Query if *param.name == *name => return Some((param, at)),
                Origin::Group(members) => {
                    if let Some(found) = members.iter().position(|one| *one.name == *name) {
                        return Some((&members[found], at + found));
                    }
                }
                _ => {}
            }
            at += width(param);
        }
        None
    }
}

/// Where the problems of a parameter are.
fn place(param: &Param) -> Place {
    match param.origin {
        Origin::Header(_) => Place::Header,
        Origin::Cookie => Place::Cookie,
        _ => Place::Query,
    }
}

fn done(args: Vec<Data>, mut problems: Vec<Problem>) -> Result<Vec<Data>, Vec<Problem>> {
    problems.truncate(MAX_PROBLEMS);
    if problems.is_empty() {
        Ok(args)
    } else {
        Err(problems)
    }
}

fn width(param: &Param) -> usize {
    match &param.origin {
        Origin::Group(members) => members.len(),
        _ => 1,
    }
}

/// Decodes a name or value of a query string. `+` is a space, as in HTML forms,
/// and `%2B` is a plus sign. Requires valid UTF-8.
pub(crate) fn query_decode(input: &str) -> Option<Cow<'_, str>> {
    if !input.contains('+') {
        return percent_decode(input);
    }
    percent_decode(&input.replace('+', " ")).map(|text| Cow::Owned(text.into_owned()))
}

/// Decodes `%XX` and requires valid UTF-8. `+` stays a plus sign, because a
/// path is not a form.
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
