//! Types of request data, compiled once at startup.
//!
//! JSON is checked while it is read, so nothing is built from a body that does
//! not fit. Every problem is reported with its place, up to a limit. Messages
//! name fields but never repeat a value that the client sent.

use std::cell::RefCell;
use std::fmt::{self, Display, Write};
use std::sync::Arc;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::{TextRule, Value};

/// Problems reported for one request.
pub const MAX_PROBLEMS: usize = 20;

/// Longest part of an unknown field name that is repeated in a message.
const MAX_NAME: usize = 64;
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
    List {
        item: Box<Type>,
        min_len: usize,
        max_len: usize,
    },
    Object(Vec<Field>),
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

type Checked = Result<Value, String>;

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
            Self::Decimal => "text",
            Self::List { .. } => "list",
            Self::Object(_) => "object",
            Self::Union(_) => "union",
            Self::Nullable(_) => "null",
        }
    }

    pub(crate) fn unwrapped(&self) -> &Self {
        match self {
            Self::Nullable(inner) => inner.unwrapped(),
            other => other,
        }
    }

    fn expected(&self) -> String {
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
            Self::List { .. } => "must be a list",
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

    fn check_int(&self, number: i64) -> Checked {
        match self.unwrapped() {
            Self::Int { min, max } => within(&number, min, max).map(|()| Value::Int(number)),
            Self::Float { .. } => self.check_float(number as f64),
            Self::Choice(values) => pick(values, |v| *v == Value::Int(number)),
            _ => Err(self.expected()),
        }
    }

    fn check_float(&self, number: f64) -> Checked {
        match self.unwrapped() {
            Self::Float { min, max } => within(&number, min, max).map(|()| Value::Float(number)),
            _ => Err(self.expected()),
        }
    }

    fn check_text(&self, text: &str) -> Checked {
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

fn length(len: usize, min: usize, max: usize, unit: &str) -> Result<(), String> {
    if len < min {
        Err(format!("must have at least {min} {unit}"))
    } else if len > max {
        Err(format!("must have at most {max} {unit}"))
    } else {
        Ok(())
    }
}

/// Only the canonical spelling: no plus sign, leading zero or `-0`.
fn parse_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let canonical = match digits.as_bytes() {
        [] => false,
        [b'0'] => digits.len() == text.len(),
        [b'0', ..] => false,
        rest => rest.iter().all(u8::is_ascii_digit),
    };
    if canonical { text.parse().ok() } else { None }
}

/// The number written by exactly these digits.
fn number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |n, b| {
        b.is_ascii_digit().then(|| n * 10 + u32::from(b - b'0'))
    })
}

fn is_date(text: &[u8]) -> bool {
    let &[y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2] = text else {
        return false;
    };
    let (Some(year), Some(month), Some(day)) = (
        number(&[y1, y2, y3, y4]),
        number(&[m1, m2]),
        number(&[d1, d2]),
    ) else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1 && (1..=days).contains(&day)
}

fn is_date_time(text: &[u8]) -> bool {
    let Some((date, rest)) = text.split_at_checked(10) else {
        return false;
    };
    let &[b'T', h1, h2, b':', m1, m2, b':', s1, s2, ref rest @ ..] = rest else {
        return false;
    };
    // Leap seconds are refused, because Python cannot hold them.
    let below = |pair: [u8; 2], limit| number(&pair).is_some_and(|n| n < limit);
    let offset = match rest {
        [b'.', rest @ ..] => {
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if !(1..=6).contains(&digits) {
                return false;
            }
            &rest[digits..]
        }
        rest => rest,
    };
    let offset_fits = match *offset {
        [b'Z'] => true,
        [b'+' | b'-', h1, h2, b':', m1, m2] => below([h1, h2], 24) && below([m1, m2], 60),
        _ => false,
    };
    is_date(date)
        && below([h1, h2], 24)
        && below([m1, m2], 60)
        && below([s1, s2], 60)
        && offset_fits
}

fn is_uuid(text: &[u8]) -> bool {
    text.len() == 36
        && text.iter().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => *b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn is_decimal(text: &[u8]) -> bool {
    let text = text.strip_prefix(b"-").unwrap_or(text);
    let mut parts = text.splitn(2, |b| *b == b'.');
    let whole = parts.next().unwrap_or_default();
    let digits = |part: &[u8]| !part.is_empty() && part.iter().all(u8::is_ascii_digit);
    text.len() <= 40
        && digits(whole)
        && (whole.len() == 1 || whole[0] != b'0')
        && parts.next().is_none_or(digits)
}

/// Reads a JSON body. Either it fits the type completely, or all problems
/// that were found are returned.
pub fn parse_json(ty: &Type, body: &[u8]) -> Result<Data, Vec<Problem>> {
    let whole = |message: String| {
        vec![Problem {
            place: Place::Body,
            field: String::new(),
            message,
        }]
    };
    if body.is_empty() {
        return Err(whole("is required".into()));
    }
    let report = Report::default();
    let mut json = serde_json::Deserializer::from_slice(body);
    let seed = Seed {
        ty,
        report: &report,
    };
    let read = seed.deserialize(&mut json);
    match read.and_then(|data| json.end().map(|()| data)) {
        Err(e) => Err(whole(format!(
            "is not valid JSON (line {}, column {})",
            e.line(),
            e.column()
        ))),
        Ok(data) => {
            let problems = report.problems.into_inner();
            if problems.is_empty() {
                Ok(data)
            } else {
                Err(problems)
            }
        }
    }
}

enum Step<'t> {
    Field(&'t str),
    Index(usize),
}

/// Where the reader is, and what it has found.
#[derive(Default)]
struct Report<'t> {
    steps: RefCell<Vec<Step<'t>>>,
    problems: RefCell<Vec<Problem>>,
}

impl<'t> Report<'t> {
    fn inside<T>(&self, step: Step<'t>, read: impl FnOnce() -> T) -> T {
        self.steps.borrow_mut().push(step);
        let result = read();
        self.steps.borrow_mut().pop();
        result
    }

    /// Adds a problem at the current place, or at a field below it.
    fn add(&self, field: Option<&str>, message: String) {
        let mut problems = self.problems.borrow_mut();
        if problems.len() == MAX_PROBLEMS {
            return;
        }
        let mut path = String::new();
        let steps = self.steps.borrow();
        for step in steps.iter().map(Some).chain([None]) {
            let name = match step {
                Some(Step::Index(i)) => {
                    let _ = write!(path, "[{i}]");
                    continue;
                }
                Some(Step::Field(name)) => name,
                None => match field {
                    Some(name) => name,
                    None => break,
                },
            };
            if !path.is_empty() {
                path.push('.');
            }
            path.push_str(name);
        }
        problems.push(Problem {
            place: Place::Body,
            field: path,
            message,
        });
    }
}

/// Reads one JSON value as `ty`. A value that does not fit is reported and
/// skipped, so the rest is still checked. Only broken JSON ends the reading.
struct Seed<'r, 't> {
    ty: &'t Type,
    report: &'r Report<'t>,
}

const NOTHING: Data = Data::Value(Value::Null);

impl<'r, 't> Seed<'r, 't> {
    /// The member of a union that reads this kind of JSON value. None for any other type.
    fn member(&self, kind: &str) -> Option<Seed<'r, 't>> {
        let Type::Union(members) = self.ty.unwrapped() else {
            return None;
        };
        let ty = members.iter().find(|member| member.json_kind() == kind)?;
        Some(Seed {
            ty,
            report: self.report,
        })
    }
}

impl Seed<'_, '_> {
    fn take(&self, checked: Checked) -> Data {
        match checked {
            Ok(value) => Data::Value(value),
            Err(message) => self.refuse(message),
        }
    }

    fn refuse(&self, message: String) -> Data {
        self.report.add(None, message);
        NOTHING
    }
}

impl<'de> DeserializeSeed<'de> for Seed<'_, '_> {
    type Value = Data;

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<Data, D::Error> {
        json.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Seed<'_, '_> {
    type Value = Data;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Data, E> {
        Ok(match self.ty {
            Type::Nullable(_) => NOTHING,
            _ => self.refuse("must not be null".into()),
        })
    }

    fn visit_bool<E: serde::de::Error>(self, flag: bool) -> Result<Data, E> {
        if let Some(member) = self.member("bool") {
            return member.visit_bool(flag);
        }
        Ok(match self.ty.unwrapped() {
            Type::Bool => Data::Value(Value::Bool(flag)),
            _ => self.refuse(self.ty.expected()),
        })
    }

    fn visit_i64<E: serde::de::Error>(self, number: i64) -> Result<Data, E> {
        if let Some(member) = self.member("number") {
            return member.visit_i64(number);
        }
        Ok(self.take(self.ty.check_int(number)))
    }

    fn visit_u64<E: serde::de::Error>(self, number: u64) -> Result<Data, E> {
        if let Some(member) = self.member("number") {
            return member.visit_u64(number);
        }
        Ok(match (i64::try_from(number), self.ty.unwrapped()) {
            (Ok(number), _) => self.take(self.ty.check_int(number)),
            (Err(_), Type::Int { max, .. }) => self.refuse(format!("must be at most {max}")),
            (Err(_), _) => self.take(self.ty.check_float(number as f64)),
        })
    }

    fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<Data, E> {
        if let Some(member) = self.member("number") {
            return member.visit_f64(number);
        }
        Ok(self.take(self.ty.check_float(number)))
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Data, E> {
        if let Some(member) = self.member("text") {
            return member.visit_str(text);
        }
        Ok(self.take(self.ty.check_text(text)))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut json: A) -> Result<Data, A::Error> {
        if let Some(member) = self.member("list") {
            return member.visit_seq(json);
        }
        let Type::List {
            item,
            min_len,
            max_len,
        } = self.ty.unwrapped()
        else {
            while json.next_element::<IgnoredAny>()?.is_some() {}
            return Ok(self.refuse(self.ty.expected()));
        };
        let mut items = Vec::new();
        while items.len() < *max_len {
            let seed = Seed {
                ty: item,
                report: self.report,
            };
            let next = self
                .report
                .inside(Step::Index(items.len()), || json.next_element_seed(seed))?;
            match next {
                Some(data) => items.push(data),
                None => break,
            }
        }
        let mut len = items.len();
        while json.next_element::<IgnoredAny>()?.is_some() {
            len += 1;
        }
        Ok(match length(len, *min_len, *max_len, "items") {
            Ok(()) => Data::List(items),
            Err(message) => self.refuse(message),
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut json: A) -> Result<Data, A::Error> {
        if let Some(member) = self.member("object") {
            return member.visit_map(json);
        }
        let Type::Object(fields) = self.ty.unwrapped() else {
            while json.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            return Ok(self.refuse(self.ty.expected()));
        };
        let mut data: Vec<Option<Data>> = vec![None; fields.len()];
        while let Some(key) = json.next_key_seed(KeySeed { fields })? {
            let index = match key {
                Key::Known(index) if data[index].is_none() => index,
                Key::Known(index) => {
                    let name = &fields[index].name;
                    self.report.add(Some(name), "is given twice".into());
                    json.next_value::<IgnoredAny>()?;
                    continue;
                }
                Key::Unknown(name) => {
                    self.report.add(Some(&name), "is not a known field".into());
                    json.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            let field = &fields[index];
            let seed = Seed {
                ty: &field.ty,
                report: self.report,
            };
            let value = self
                .report
                .inside(Step::Field(&field.name), || json.next_value_seed(seed))?;
            data[index] = Some(value);
        }
        for (field, value) in fields.iter().zip(&data) {
            if value.is_none() && field.required {
                self.report.add(Some(&field.name), "is required".into());
            }
        }
        Ok(Data::Object(data))
    }
}

enum Key {
    Known(usize),
    Unknown(String),
}

/// Finds the field of a key without copying the key.
struct KeySeed<'t> {
    fields: &'t [Field],
}

impl<'de> DeserializeSeed<'de> for KeySeed<'_> {
    type Value = Key;

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<Key, D::Error> {
        json.deserialize_str(self)
    }
}

impl Visitor<'_> for KeySeed<'_> {
    type Value = Key;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a field name")
    }

    fn visit_str<E>(self, name: &str) -> Result<Key, E> {
        Ok(match self.fields.iter().position(|f| *f.name == *name) {
            Some(index) => Key::Known(index),
            None => Key::Unknown(shorten(name)),
        })
    }
}

/// An unknown name as it may be repeated to the client.
pub(crate) fn shorten(name: &str) -> String {
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].into()
}
