//! Reads a JSON body against its type.
//!
//! JSON is checked while it is read, so nothing is built from a body that does
//! not fit. Every problem is reported with its place, up to a limit. Messages
//! name fields but never repeat a value that the client sent.

use std::cell::RefCell;
use std::fmt::{self, Write};

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

use crate::Value;
use crate::types::{Checked, Data, Fault, Field, MAX_PROBLEMS, Place, Problem, Type, length};

/// Longest part of an unknown field name that is repeated in a message.
const MAX_NAME: usize = 64;

/// Reads a JSON body. Either it fits the type completely, or all problems
/// that were found are returned.
pub fn parse_json(ty: &Type, body: &[u8]) -> Result<Data, Vec<Problem>> {
    parse(ty, body, false)
}

/// [`parse_json`] for the answer of another system: it may send more fields than
/// the type names, and those are skipped at every depth.
pub fn parse_foreign_json(ty: &Type, body: &[u8]) -> Result<Data, Vec<Problem>> {
    parse(ty, body, true)
}

fn parse(ty: &Type, body: &[u8], foreign: bool) -> Result<Data, Vec<Problem>> {
    let report = Report { foreign, ..Report::default() };
    let whole = |fault: Fault| vec![Problem::new(Place::Body, "", fault)];
    if body.is_empty() {
        return Err(whole(Fault::new("required", "is required")));
    }
    let mut json = serde_json::Deserializer::from_slice(body);
    let seed = Seed {
        ty,
        report: &report,
    };
    let read = seed.deserialize(&mut json);
    match read.and_then(|data| json.end().map(|()| data)) {
        Err(e) => {
            let message = format!("is not valid JSON (line {}, column {})", e.line(), e.column());
            Err(whole(Fault::new("json", message)))
        }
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

/// A value of a set that stands earlier.
fn twice() -> Fault {
    Fault::new("duplicate", "is given twice")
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
    /// Fields that the type does not know are skipped, not reported.
    foreign: bool,
}

impl<'t> Report<'t> {
    fn inside<T>(&self, step: Step<'t>, read: impl FnOnce() -> T) -> T {
        self.steps.borrow_mut().push(step);
        let result = read();
        self.steps.borrow_mut().pop();
        result
    }

    /// Adds a problem at the current place, or at a field below it.
    fn add(&self, field: Option<&str>, fault: Fault) {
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
        problems.push(Problem::new(Place::Body, path, fault));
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
            Err(fault) => self.refuse(fault),
        }
    }

    fn refuse(&self, fault: Fault) -> Data {
        self.report.add(None, fault);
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
            _ => self.refuse(Fault::new("type", "must not be null")),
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
            (Err(_), Type::Int { max, .. }) => {
                self.refuse(Fault::with("max", max, format!("must be at most {max}")))
            }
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
        if let Type::Tuple(types) = self.ty.unwrapped() {
            let mut items = Vec::with_capacity(types.len());
            for ty in types {
                let seed = Seed {
                    ty,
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
            return Ok(match length(len, types.len(), types.len(), "items") {
                Ok(()) => Data::List(items),
                Err(fault) => self.refuse(fault),
            });
        }
        let Type::List {
            item,
            min_len,
            max_len,
            unique,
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
        if *unique {
            for at in crate::unique::arrange(item, &mut items) {
                self.report.inside(Step::Index(at), || self.report.add(None, twice()));
            }
        }
        Ok(match length(len, *min_len, *max_len, "items") {
            Ok(()) => Data::List(items),
            Err(fault) => self.refuse(fault),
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
                    self.report.add(Some(name), Fault::new("duplicate", "is given twice"));
                    json.next_value::<IgnoredAny>()?;
                    continue;
                }
                Key::Unknown(name) => {
                    if self.report.foreign {
                        json.next_value::<IgnoredAny>()?;
                        continue;
                    }
                    self.report.add(Some(&name), Fault::new("unknown", "is not a known field"));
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
                self.report.add(Some(&field.name), Fault::new("required", "is required"));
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
pub fn shorten(name: &str) -> String {
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].into()
}
