//! One value of the path or the query, and the names that a client sends.

use pyo3::prelude::*;
use v2_router::{Origin, Param};
use v2_schema::{Named, Slot, Type, Value};

use crate::errors::stop;
use super::super::argument::Argument;
use super::super::build::Builder;
use super::super::shape::{Shape, keeps_rules};
use super::super::tools::Parameter;

pub(super) fn named(name: &str, slot: Slot, ty: Type, required: bool) -> Named {
    Named {
        name: name.into(),
        slot,
        ty,
        required,
    }
}

/// Each name that a client sends stands for one parameter, and each name of the
/// query, each header and each cookie is read by one.
pub(super) fn unique(params: &[Named], query: &[Param], place: &str) -> PyResult<()> {
    for (at, one) in params.iter().enumerate() {
        if params[..at].iter().any(|other| other.name == one.name) {
            stop!("{place}: two parameters are sent as '{}'. Rename one of them.", one.name);
        }
    }
    for (at, one) in query.iter().enumerate() {
        let header = |param: &Param| match param.origin() {
            Origin::Header(name) => Some(name.clone()),
            _ => None,
        };
        let cookie = |param: &Param| matches!(param.origin(), Origin::Cookie).then(|| param.name().to_owned());
        for other in &query[..at] {
            if header(one).is_some() && header(one) == header(other) {
                stop!("{place}: two parameters read the header {}. Keep one.", other.name());
            }
            if cookie(one).is_some() && cookie(one) == cookie(other) {
                stop!("{place}: two parameters read the cookie {}. Keep one.", other.name());
            }
        }
    }
    Ok(())
}

/// A path or query parameter: one value, never null when it is sent.
pub(super) fn single(parameter: &Parameter<'_>, name: &str, shape: Shape, here: &str) -> PyResult<(Param, Argument)> {
    if shape.is_body() {
        stop!("{here} is part of the path and must be a single value");
    }
    if matches!(shape.builder, Builder::Secret) {
        stop!("{here} is a Secret. Addresses end up in logs, so take it in the body.");
    }
    if matches!(shape.ty, Type::Union(_)) {
        stop!(
            "{here} is a union. A path or query value takes one type, such as str or int. Write \
             that one type."
        );
    }
    if shape.nullable && parameter.default.is_none() {
        stop!("{here} can be None only when it is left out. Add `= None`.");
    }
    let (ty, builder) = shape.checked();
    if let Some(default) = &parameter.default
        && !keeps_rules(&ty, default)
    {
        stop!(
            "{here}: the default {} breaks the parameter's own rules",
            default.repr()?
        );
    }
    let param = Param::new(name, ty);
    let default = parameter
        .default
        .as_ref()
        .map(|value| value.clone().unbind());
    // A sent value is never null, so null stands for the default.
    let param = match default {
        Some(_) => param.or(Value::Null),
        None => param,
    };
    Ok((param, Argument { builder, default }))
}
