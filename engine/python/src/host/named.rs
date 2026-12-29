//! The fields that a refusal of the database names, under the names the client
//! sent. The database knows the fields of the model; a route knows its inputs.
//! A field that is no input of the route gets no entry.

use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use v2_schema::{Fault, Place, Problem, Slot, Type};

use crate::declare::{Operation, Source};

/// One input of a route: the name in Python, and where and how the client sends it.
pub(crate) struct Sent {
    name: Box<str>,
    place: Place,
    outside: Box<str>,
}

/// Every input of a route that one name stands for. A name that two inputs have,
/// such as one in the path and one in the body, is left out: a wrong mark is worse
/// than none.
pub(crate) fn sent(py: Python<'_>, operation: &Operation) -> Box<[Sent]> {
    let python = |outside: &str| -> Box<str> {
        let found = operation.sent_names.pairs.iter().find(|one| &*one.1 == outside);
        found.map_or(outside, |one| &one.0).into()
    };
    let mut all = Vec::new();
    let mut add = |name: Box<str>, place, outside: &str| {
        all.push(Sent { name, place, outside: outside.into() });
    };
    for param in &operation.params {
        match &param.slot {
            Slot::Path(_) => add(param.name.as_str().into(), Place::Path, &param.name),
            Slot::Query | Slot::Filter(_) => add(python(&param.name), Place::Query, &param.name),
            Slot::Header(wire) => add(param.name.as_str().into(), Place::Header, wire),
            Slot::Cookie(wire) => add(param.name.as_str().into(), Place::Cookie, wire),
            // The fields of the body, not the parameter that holds them.
            Slot::Body => {
                if let Type::Object(fields) = param.ty.unwrapped() {
                    for field in fields {
                        add(python(&field.name), Place::Body, &field.name);
                    }
                }
            }
        }
    }
    for source in &operation.sources {
        let Source::Form(form) = source else { continue };
        for (slot, value) in form.layout.slots.iter().zip(&form.fields) {
            if let Ok(name) = value.name.bind(py).to_str() {
                add(name.into(), Place::Form, &slot.name);
            }
        }
    }
    let twice = |one: &Sent| all.iter().filter(|other| other.name == one.name).count() > 1;
    let keep: Vec<bool> = all.iter().map(|one| !twice(one)).collect();
    let mut keep = keep.into_iter();
    all.retain(|_| keep.next() == Some(true));
    all.into()
}

/// What an entry says. The names are the rules of `v2-db`.
pub(crate) fn said(rule: &str) -> &'static str {
    match rule {
        "unique" => "is taken",
        "not_found" => "points to nothing that is there",
        "in_use" => "other rows still point to it",
        "required" => "is required",
        "max_length" => "is too long",
        "range" => "is out of range",
        "type" => "does not have the form of its column",
        _ => "breaks a rule of the table",
    }
}

/// The `fields` of an answer for the `(field, rule)` that a module gave.
pub(crate) fn problems(sent: &[Sent], fields: &[(String, String)]) -> Vec<Problem> {
    fields
        .iter()
        .filter_map(|(field, rule)| {
            let input = sent.iter().find(|one| *one.name == **field)?;
            let fault = Fault { rule: rule.clone().into(), limit: None, message: said(rule).into() };
            Some(Problem::new(input.place, &*input.outside, fault))
        })
        .collect()
}

/// Gives the `fields` of a database error, which name the model, the names of the
/// route. They are those without a place; what an app wrote itself stays.
pub(crate) fn rename(operation: &Operation, error: &PyErr, py: Python<'_>) -> PyResult<()> {
    let value = error.value(py);
    let Some(fields) = value.getattr_opt(intern!(py, "fields"))? else {
        return Ok(());
    };
    let Ok(fields) = fields.cast_into::<PyTuple>() else {
        return Ok(());
    };
    let unnamed = |one: &Bound<'_, PyAny>| {
        one.getattr(intern!(py, "place")).and_then(|place| place.extract::<&str>().map(str::is_empty))
    };
    if !fields.iter().any(|one| unnamed(&one).unwrap_or(false)) {
        return Ok(());
    }
    let sent = sent(py, operation);
    let class = py.import("vector2.errors")?.getattr("Problem")?;
    let mut named = Vec::with_capacity(fields.len());
    for one in fields.iter() {
        if !unnamed(&one)? {
            named.push(one);
            continue;
        }
        let field: String = one.getattr(intern!(py, "field"))?.extract()?;
        let Some(input) = sent.iter().find(|input| *input.name == *field) else {
            continue;
        };
        let (rule, message) = (one.getattr(intern!(py, "rule"))?, one.getattr(intern!(py, "message"))?);
        named.push(class.call1((input.place.name(), &*input.outside, rule, message))?);
    }
    value.setattr(intern!(py, "fields"), PyTuple::new(py, named)?)
}
