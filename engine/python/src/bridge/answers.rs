//! Module answers as Python values, and call errors as exceptions.
//!
//! A value goes to the type the caller asks for. A dataclass is built from its
//! fields in order; a generic alias such as `Sheet[Row]` substitutes its type
//! variables. A null for a field that is not nullable uses the field's default,
//! and is an error of the module when there is none.

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyTuple, PyType};
use v2_abi::Value;
use v2_loader::{CallError, Kind};

use super::cells::ModuleError;
use super::kinds::delta_of_text;
use super::shape::shape_of;

/// Pairs of a type variable and what it stands for.
type Env<'py> = Vec<(Bound<'py, PyAny>, Bound<'py, PyAny>)>;

/// A module's value as Python, by the type the caller asks for. Without a type,
/// the cell decides.
///
/// # Errors
/// The cell does not fit the type, or a required field is null.
pub(crate) fn to_python<'py>(py: Python<'py>, value: Value<'_>, hint: Option<&Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
    let Some(hint) = hint else {
        return untyped(py, value);
    };
    let typing = py.import("typing")?;
    let origin = typing.call_method1("get_origin", (hint,))?;
    if origin.is_none() {
        return plain(py, value, hint);
    }
    let union = typing.getattr("Union")?;
    let union_type = py.import("types")?.getattr("UnionType")?;
    if origin.is(&union) || origin.is(&union_type) {
        return optional(py, value, hint);
    }
    let args = typing.call_method1("get_args", (hint,))?;
    if origin.is(&py.import("builtins")?.getattr("list")?) {
        let Value::List(items) = value else {
            return Err(PyTypeError::new_err("the module answered a value that is not a list"));
        };
        let element = args.get_item(0)?;
        let list = PyList::empty(py);
        for item in items {
            list.append(to_python(py, item.get(), Some(&element))?)?;
        }
        return Ok(list.into_any());
    }
    let builtins = py.import("builtins")?;
    if origin.is(&builtins.getattr("set")?) || origin.is(&builtins.getattr("frozenset")?) {
        let Value::List(items) = value else {
            return Err(PyTypeError::new_err("the module answered a value that is not a list"));
        };
        let element = args.get_item(0)?;
        let made = items.iter().map(|item| to_python(py, item.get(), Some(&element))).collect::<PyResult<Vec<_>>>()?;
        return origin.call1((PyList::new(py, made)?,));
    }
    // A generic dataclass: its parameters take the arguments of the alias.
    let parameters = origin.getattr("__parameters__")?;
    let mut env: Env<'py> = Vec::new();
    for (param, arg) in parameters.try_iter()?.zip(args.try_iter()?) {
        env.push((param?, arg?));
    }
    build(py, &origin, value, &env)
}

/// A hint that is a plain class: a dataclass, a date-like type, or a scalar.
fn plain<'py>(py: Python<'py>, value: Value<'_>, hint: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    if hint.is_instance_of::<PyType>() && is_dataclass(py, hint)? {
        return build(py, hint, value, &Env::new());
    }
    let module = hint.getattr("__module__")?.extract::<String>()?;
    if let (Value::Text(text), "datetime" | "uuid" | "decimal") = (value, module.as_str()) {
        let name = hint.getattr("__name__")?.extract::<String>()?;
        return match name.as_str() {
            "datetime" | "date" | "time" => hint.call_method1("fromisoformat", (text,)),
            "timedelta" => delta_of_text(py, text),
            _ => hint.call1((text,)),
        };
    }
    untyped(py, value)
}

/// `X | None` and `Optional[X]`: null is None, anything else is `X`.
fn optional<'py>(py: Python<'py>, value: Value<'_>, hint: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    if matches!(value, Value::Null) {
        return Ok(py.None().into_bound(py));
    }
    let typing = py.import("typing")?;
    let none_type = py.None().into_bound(py).get_type().into_any();
    for arg in typing.call_method1("get_args", (hint,))?.try_iter()? {
        let arg = arg?;
        if !arg.is_none() && !arg.is(&none_type) {
            return to_python(py, value, Some(&arg));
        }
    }
    untyped(py, value)
}

fn is_dataclass(py: Python<'_>, class: &Bound<'_, PyAny>) -> PyResult<bool> {
    py.import("dataclasses")?.call_method1("is_dataclass", (class,))?.is_truthy()
}

/// Builds a dataclass from its fields in order. Keyword arguments, so a default
/// that is not sent stays the default.
fn build<'py>(py: Python<'py>, class: &Bound<'py, PyAny>, value: Value<'_>, env: &Env<'py>) -> PyResult<Bound<'py, PyAny>> {
    let Value::List(items) = value else {
        return Err(PyTypeError::new_err("the module answered a value that is not a list, for a dataclass"));
    };
    let shape = shape_of(py, class)?;
    if items.len() != shape.fields.len() {
        return Err(PyValueError::new_err(format!(
            "the module answered {} values for {} fields",
            items.len(),
            shape.fields.len()
        )));
    }
    let kwargs = PyDict::new(py);
    for (field, item) in shape.fields.iter().zip(items) {
        let ty = substitute(py, field.ty.bind(py), env)?;
        match item.get() {
            Value::Null if field.nullable => kwargs.set_item(&field.name, py.None())?,
            Value::Null if !field.required => {}
            Value::Null => {
                return Err(PyValueError::new_err(format!(
                    "the module answered null for {}, which has no default. Fix the module.",
                    field.name
                )));
            }
            other => kwargs.set_item(&field.name, to_python(py, other, Some(&ty))?)?,
        }
    }
    class.call(PyTuple::empty(py), Some(&kwargs))
}

/// A type with the type variables of `env` replaced, such as `list[T]` as `list[Row]`.
fn substitute<'py>(py: Python<'py>, ty: &Bound<'py, PyAny>, env: &Env<'py>) -> PyResult<Bound<'py, PyAny>> {
    for (param, arg) in env {
        if ty.is(param) {
            return Ok(arg.clone());
        }
    }
    if env.is_empty() {
        return Ok(ty.clone());
    }
    let typing = py.import("typing")?;
    let origin = typing.call_method1("get_origin", (ty,))?;
    if origin.is_none() || !origin.is(&py.import("builtins")?.getattr("list")?) {
        return Ok(ty.clone());
    }
    let element = typing.call_method1("get_args", (ty,))?.get_item(0)?;
    let element = substitute(py, &element, env)?;
    py.import("builtins")?.getattr("list")?.get_item(element)
}

pub(crate) fn untyped<'py>(py: Python<'py>, value: Value<'_>) -> PyResult<Bound<'py, PyAny>> {
    Ok(match value {
        Value::Null => py.None().into_bound(py),
        Value::Bool(flag) => flag.into_pyobject(py)?.to_owned().into_any(),
        Value::Int(number) => number.into_pyobject(py)?.into_any(),
        Value::Float(number) => number.into_pyobject(py)?.into_any(),
        Value::Text(text) => text.into_pyobject(py)?.into_any(),
        Value::Bytes(bytes) => PyBytes::new(py, bytes).into_any(),
        Value::List(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(untyped(py, item.get())?)?;
            }
            list.into_any()
        }
    })
}

/// The engine's own error classes, by the code of a refusal. Any other code is
/// `Invalid`, so the client gets a 422 and not a crash.
fn refusal(py: Python<'_>, code: &str, message: &str, fields: &[(String, String)]) -> PyErr {
    // `409:E_OUT_OF_STOCK:shop.OutOfStock`: the error of that `check`.
    if code.contains(':') {
        let again = py
            .import("vector2.errors")
            .and_then(|module| module.getattr("_again"))
            .and_then(|again| again.call1((code, message)));
        return match again {
            Ok(exception) => PyErr::from_value(exception),
            Err(error) => error,
        };
    }
    let class = match code {
        "E_NOT_FOUND" => "NotFound",
        "E_CONFLICT" => "Conflict",
        "E_FORBIDDEN" => "Forbidden",
        "E_UNAVAILABLE" => "Unavailable",
        "E_TOO_LARGE" => "TooLarge",
        "E_UNAUTHORIZED" => "Unauthorized",
        "E_RATE_LIMIT" => "RateLimited",
        "E_DEADLINE" => "DeadlineExceeded",
        "E_UNCERTAIN" => "Uncertain",
        _ => "Invalid",
    };
    let made = py
        .import("vector2.errors")
        .and_then(|module| module.getattr(class))
        .and_then(|class| class.call1((message,)))
        .and_then(|error| with_fields(py, error, fields));
    match made {
        Ok(exception) => PyErr::from_value(exception),
        Err(error) => error,
    }
}

/// The fields of the model that a refusal names, without a place: the route that
/// answers gives them the names of its inputs (`host::named`).
fn with_fields<'py>(
    py: Python<'py>,
    error: Bound<'py, PyAny>,
    fields: &[(String, String)],
) -> PyResult<Bound<'py, PyAny>> {
    if fields.is_empty() || !error.hasattr("fields")? {
        return Ok(error);
    }
    let class = py.import("vector2.errors")?.getattr("Problem")?;
    let problems = fields
        .iter()
        .map(|(field, rule)| class.call1(("", field, rule, crate::host::said(rule))))
        .collect::<PyResult<Vec<_>>>()?;
    error.setattr("fields", PyTuple::new(py, problems)?)?;
    Ok(error)
}

/// A call that failed, as an exception. A refusal keeps its text and its class; the
/// rest is written to the log, and the exception says only where to look.
pub(crate) fn module_error(py: Python<'_>, error: CallError) -> PyErr {
    match error.kind {
        Kind::Refused => refusal(py, &error.code, &error.message, &error.fields),
        _ => {
            v2_loader::write_log(v2_abi::level::ERROR, &format!("module call failed: {error}"));
            ModuleError::new_err("the module failed. The reason is in the log.")
        }
    }
}
