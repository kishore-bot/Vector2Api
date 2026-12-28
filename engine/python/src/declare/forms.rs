//! Decides at startup whether the arguments of a handler can go to a module
//! without Python, and how. `None` means: build the Python objects, as always.
//! A wrong "no" costs time only, so every doubt is a "no".

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyFloat, PyFrozenSet, PyInt, PyList, PySet, PyString, PyTuple, PyType};
use v2_schema::Type;

use super::build::Builder;
use super::tools::Tools;
use super::units::{Operation, Source};
use crate::bridge::forms::{Form, Input, Place, Stored};

/// The arguments of the handler in order.
pub(crate) fn inputs(tools: &Tools<'_>, operation: &Operation) -> PyResult<Option<Vec<Input>>> {
    if operation.streams || !operation.needs.steps.is_empty() {
        return Ok(None);
    }
    let mut inputs = Vec::with_capacity(operation.sources.len());
    for source in &operation.sources {
        let (place, found, argument) = match source {
            Source::Path(at, argument) => {
                (Place::Path(*at), operation.path_params.get(*at), argument)
            }
            Source::Query(at, argument) => {
                (Place::Query(*at), operation.query_params.get(*at), argument)
            }
            Source::Body(builder) => {
                let Some(ty) = &operation.body else {
                    return Ok(None);
                };
                let Some(form) = form(tools, ty, builder)? else {
                    return Ok(None);
                };
                inputs.push(Input {
                    place: Place::Body,
                    form,
                    default: None,
                });
                continue;
            }
            // Only its `user_id` may go on: `host::forward::arranged` sees to it.
            Source::Caller => {
                inputs.push(Input {
                    place: Place::Caller,
                    form: Form::Plain,
                    default: None,
                });
                continue;
            }
            Source::Client
                | Source::CheckedBody(_)
                | Source::Form(_)
                | Source::LastEventId
                | Source::Language(_)
                | Source::Session
                | Source::CookieSession(..)
                | Source::Request
                | Source::Injected(_) => return Ok(None),
        };
        let (Some(param), (builder, default)) = (found, argument.parts()) else {
            return Ok(None);
        };
        let Some(form) = form(tools, param.ty(), builder)? else {
            return Ok(None);
        };
        let default = match default {
            Some(default) => match stored(tools, default.bind(tools.py))? {
                Some(default) => Some(default),
                None => return Ok(None),
            },
            None => None,
        };
        inputs.push(Input {
            place,
            form,
            default,
        });
    }
    Ok(Some(inputs))
}

fn form(tools: &Tools<'_>, ty: &Type, builder: &Builder) -> PyResult<Option<Form>> {
    Ok(match (ty.unwrapped(), builder) {
        (Type::Bool | Type::Int { .. } | Type::Float { .. } | Type::Text { .. }, Builder::Plain)
        | (Type::Choice(_), Builder::Choice(_))
        | (Type::Date | Type::Time | Type::Decimal, Builder::FromText(_)) => Some(Form::Plain),
        (Type::Duration { .. }, Builder::Duration) => Some(Form::Duration),
        (Type::Uuid, Builder::FromText(_)) => Some(Form::Lower),
        (Type::DateTime, Builder::FromText(_)) => Some(Form::Time),
        (Type::List { item, .. }, Builder::List(builder) | Builder::Set(builder, _)) => {
            form(tools, item, builder)?.map(|item| Form::List(Box::new(item)))
        }
        (Type::Union(types), Builder::Union(builders)) => {
            let mut members = Vec::with_capacity(types.len());
            for (ty, (kind, builder)) in types.iter().zip(builders) {
                let Some(member) = form(tools, ty, builder)? else {
                    return Ok(None);
                };
                members.push((*kind, member));
            }
            Some(Form::Union(members))
        }
        // A class with `__post_init__` is built in Python, so that its check runs.
        (Type::Object(types), Builder::Object(class, builders, false, _)) => {
            let Some(defaults) = defaults(tools, class.bind(tools.py), types.len())? else {
                return Ok(None);
            };
            let mut fields = Vec::with_capacity(types.len());
            for ((field, (_, builder)), default) in types.iter().zip(builders).zip(defaults) {
                let Some(form) = form(tools, &field.ty, builder)? else {
                    return Ok(None);
                };
                // The check refuses a body without a required field, so `None` is
                // never needed for one.
                if !field.required && default.is_none() {
                    return Ok(None);
                }
                fields.push((form, default));
            }
            Some(Form::Object(fields))
        }
        // A `Secret`, and whatever comes later.
        _ => None,
    })
}

/// The default of each field, when making an object of the class does nothing but
/// set its fields. `None` when the class has code of its own.
fn defaults(
    tools: &Tools<'_>,
    class: &Bound<'_, PyAny>,
    count: usize,
) -> PyResult<Option<Vec<Option<Stored>>>> {
    let py = class.py();
    let object = py.get_type::<PyAny>();
    let plain = class.get_type().is(py.get_type::<PyType>())
        && !class.hasattr("__post_init__")?
        && class.getattr("__new__")?.is(&object.getattr("__new__")?)
        && class
            .getattr("__getattribute__")?
            .is(&object.getattr("__getattribute__")?)
        && !class.hasattr("__getattr__")?
        && generated(&class.getattr("__init__")?)?
        && (class
            .getattr("__setattr__")?
            .is(&object.getattr("__setattr__")?)
            || generated(&class.getattr("__setattr__")?)?);
    if !plain {
        return Ok(None);
    }
    let mut found = Vec::with_capacity(count);
    for field in tools
        .dataclasses
        .call_method1("fields", (class,))?
        .try_iter()?
    {
        let field = field?;
        if !field.getattr("init")?.is_truthy()? {
            return Ok(None);
        }
        // `None` here is refused above, unless the field is required.
        let default = field.getattr("default")?;
        found.push(match default.is(&tools.missing) {
            // `field(default_factory=list)` is an empty list.
            true => empty_factory(&field.getattr("default_factory")?).then_some(Stored::Empty),
            false => stored(tools, &default)?,
        });
    }
    Ok((found.len() == count).then_some(found))
}

/// `default_factory=list`, `set` or `frozenset`: nothing in it.
fn empty_factory(factory: &Bound<'_, PyAny>) -> bool {
    let py = factory.py();
    factory.is(py.get_type::<PyList>())
        || factory.is(py.get_type::<PySet>())
        || factory.is(py.get_type::<PyFrozenSet>())
}

/// Whether `dataclasses` wrote this method. Its code has no file.
fn generated(method: &Bound<'_, PyAny>) -> PyResult<bool> {
    let Some(code) = method.getattr_opt("__code__")? else {
        return Ok(false);
    };
    let file: String = code.getattr("co_filename")?.extract()?;
    Ok(file == "<string>")
}

/// A default that is one plain value.
fn stored(tools: &Tools<'_>, value: &Bound<'_, PyAny>) -> PyResult<Option<Stored>> {
    if value.is_none() {
        return Ok(Some(Stored::Null));
    }
    let collection = value.cast_exact::<PyList>().is_ok()
        || value.cast_exact::<PyTuple>().is_ok()
        || value.cast_exact::<PySet>().is_ok()
        || value.cast_exact::<PyFrozenSet>().is_ok();
    if collection && value.len()? == 0 {
        return Ok(Some(Stored::Empty));
    }
    if value.is_instance(&tools.enum_class)? {
        return stored(tools, &value.getattr("value")?);
    }
    Ok(if value.is_exact_instance_of::<PyBool>() {
        Some(Stored::Bool(value.is_truthy()?))
    } else if value.is_exact_instance_of::<PyInt>() {
        value.extract().ok().map(Stored::Int)
    } else if value.is_exact_instance_of::<PyFloat>() {
        Some(Stored::Float(value.extract()?))
    } else if let Ok(text) = value.cast_exact::<PyString>() {
        Some(Stored::Text(text.to_str()?.into()))
    } else {
        None
    })
}
