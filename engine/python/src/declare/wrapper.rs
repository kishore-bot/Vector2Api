//! `answer=`: the wrapper around the answers of a route, such as `Wrapped`. It
//! is read once; its bytes are made at the start.

use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyTuple, PyType};
use v2_core::{ErrorForm, ErrorPart};
use v2_schema::json;

use super::tools::{Tools, type_name};
use crate::errors::stop;

/// What one field of the wrapper holds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Success,
    Message,
    Data,
}

/// The fields of a wrapper class, in their order.
pub(crate) struct Wrapper {
    pub name: String,
    pub fields: Vec<(String, Role)>,
}

/// None for `Plain`.
pub(crate) fn read<'py>(tools: &Tools<'py>, class: &Bound<'py, PyAny>, place: &str) -> PyResult<Option<Wrapper>> {
    if class.is(&tools.py.import("vector2.answer")?.getattr("Plain")?) {
        return Ok(None);
    }
    let shown = class.repr()?;
    if !class.is_instance_of::<PyType>() || !tools.is_dataclass(class)? {
        stop!("{place}: answer= takes Plain, Wrapped or an own @dataclass wrapper, not {shown}");
    }
    let name = type_name(class);
    let parameters = class.getattr_opt("__type_params__")?;
    let parameters = parameters.map(|one| one.cast_into::<PyTuple>()).transpose()?;
    let data = parameters.filter(|one| one.len() == 1).map(|one| one.get_item(0)).transpose()?;
    let Some(data) = data else {
        stop!("{place}: the wrapper {name} has one type parameter: class {name}[T]");
    };
    let words = tools.py.import("vector2.answer")?;
    let builtins = tools.py.import("builtins")?;
    let mut fields: Vec<(String, Role)> = Vec::new();
    let hints = tools.hints(class, place)?;
    for one in tools.dataclasses.call_method1("fields", (class,))?.try_iter()? {
        let field: String = one?.getattr("name")?.extract()?;
        let Some(mut hint) = hints.get_item(&field)? else {
            stop!("{place}: {name}.{field} needs a type");
        };
        let mut role = None;
        if tools.is_origin(&hint, &tools.annotated)? {
            let mut args = tools.args(&hint)?.into_iter();
            hint = args.next().expect("Annotated has a type");
            for mark in args {
                for (word, found, wanted) in
                    [("IsSuccess", Role::Success, "bool"), ("MessageText", Role::Message, "str")]
                {
                    let word = words.getattr(word)?;
                    if mark.is(&word) || mark.get_type().is(&word) {
                        if !hint.is(&builtins.getattr(wanted)?) {
                            stop!("{place}: {name}.{field} is a {wanted}");
                        }
                        role = Some(found);
                    }
                }
            }
        }
        if role.is_none() && hint.is(&data) {
            role = Some(Role::Data);
        }
        let Some(role) = role else {
            stop!(
                "{place}: {name}.{field} is not known. A wrapper has a field of its type T, and \
                 may have Annotated[bool, IsSuccess()] and Annotated[str, MessageText()]."
            );
        };
        if fields.iter().any(|one| one.1 == role) {
            stop!("{place}: {name}.{field}: the wrapper has two fields of one kind");
        }
        let outside = tools.outside(&field, hints.get_item(&field)?.as_ref(), place)?;
        fields.push((outside, role));
    }
    if !fields.iter().any(|one| one.1 == Role::Data) {
        stop!("{place}: the wrapper {name} has no field of its type T, which holds the answer");
    }
    if fields.iter().any(|one| one.0 == "error" && one.1 != Role::Data) {
        stop!("{place}: {name}.error would clash with the error of a refusal. Give it another name.");
    }
    Ok(Some(Wrapper { name, fields }))
}

/// The wrapper around the errors of a path that no route serves.
pub(crate) fn app_wrapper<'py>(tools: &Tools<'py>, class: &Bound<'py, PyAny>) -> PyResult<Option<Arc<ErrorForm>>> {
    Ok(read(tools, class, "App")?.map(|wrapper| Arc::new(wrapper.refusals())))
}

impl Wrapper {
    /// What stands before and after the data of an answer that worked.
    pub fn around(&self, message: &str) -> (Vec<u8>, Vec<u8>) {
        let (mut before, mut after, mut done) = (b"{".to_vec(), Vec::new(), false);
        for (at, (field, role)) in self.fields.iter().enumerate() {
            let out = if done { &mut after } else { &mut before };
            if at > 0 {
                out.push(b',');
            }
            json::write_str(out, field);
            out.push(b':');
            match role {
                Role::Success => out.extend_from_slice(b"true"),
                Role::Message => json::write_str(out, message),
                Role::Data => done = true,
            }
        }
        after.push(b'}');
        (before, after)
    }

    /// The same form for an error, with `error` in place of the data.
    pub fn refusals(&self) -> ErrorForm {
        let mut parts = Vec::new();
        let mut text = b"{".to_vec();
        for (at, (field, role)) in self.fields.iter().enumerate() {
            if at > 0 {
                text.push(b',');
            }
            json::write_str(&mut text, if *role == Role::Data { "error" } else { field });
            text.push(b':');
            let hole = match role {
                Role::Success => {
                    text.extend_from_slice(b"false");
                    continue;
                }
                Role::Message => ErrorPart::Message,
                Role::Data => ErrorPart::Error,
            };
            parts.push(ErrorPart::Text(std::mem::take(&mut text).into()));
            parts.push(hole);
        }
        text.push(b'}');
        parts.push(ErrorPart::Text(text.into()));
        ErrorForm(parts)
    }
}
