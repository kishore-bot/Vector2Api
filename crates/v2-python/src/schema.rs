//! Compiles `vector2.core.types.Shape` into a validator for the network thread and
//! a builder that makes Python objects from what the validator let through.

use std::sync::Arc;

use pyo3::IntoPyObjectExt;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};
use v2_core::schema::data_kind;
use v2_core::{Data, Field, TextRule, Type, Value, parse_json};

use crate::encode::Encoder;

pub(crate) enum Builder {
    /// The value itself.
    Plain,
    /// Called with the checked text, such as `date.fromisoformat`.
    FromText(Py<PyAny>),
    /// From the JSON value to the enum member.
    Choice(Py<PyDict>),
    List(Box<Builder>),
    /// A class and its fields in schema order. Called with the fields that
    /// were sent, so the class applies its own defaults.
    Object(Py<PyAny>, Vec<(Py<PyString>, Builder)>),
    /// One builder for each member of a union, with the JSON kind it reads.
    Union(Vec<(&'static str, Builder)>),
}

pub(crate) fn compile(shape: &Bound<'_, PyAny>) -> PyResult<(Type, Builder)> {
    let get = |name: &str| shape.getattr(name);
    let kind: String = get("kind")?.extract()?;
    let from_text = || PyResult::Ok(Builder::FromText(get("build")?.unbind()));
    let (ty, builder) = match kind.as_str() {
        "bool" => (Type::Bool, Builder::Plain),
        "int" => {
            let (min, max) = (get("min")?.extract()?, get("max")?.extract()?);
            (Type::Int { min, max }, Builder::Plain)
        }
        "float" => {
            let (min, max) = (get("min")?.extract()?, get("max")?.extract()?);
            (Type::Float { min, max }, Builder::Plain)
        }
        "str" | "secret" => {
            let (min_len, max_len) = (get("min")?.extract()?, get("max")?.extract()?);
            let build = if kind == "secret" {
                from_text()?
            } else {
                Builder::Plain
            };
            let rule = text_rule(
                &get("format")?.extract::<String>()?,
                get("schemes")?.extract()?,
                &get("pattern")?.extract::<String>()?,
            )?;
            (
                Type::Text {
                    min_len,
                    max_len,
                    rule,
                },
                build,
            )
        }
        "date" => (Type::Date, from_text()?),
        "datetime" => (Type::DateTime, from_text()?),
        "uuid" => (Type::Uuid, from_text()?),
        "decimal" => (Type::Decimal, from_text()?),
        "choice" => {
            let members = get("build")?.cast_into::<PyDict>()?;
            let values = members
                .keys()
                .iter()
                .map(|key| match key.extract::<i64>() {
                    Ok(number) => Ok(Value::Int(number)),
                    Err(_) => Ok(Value::Text(key.extract::<String>()?.into())),
                })
                .collect::<PyResult<_>>()?;
            (Type::Choice(values), Builder::Choice(members.unbind()))
        }
        "list" => {
            let (item, build) = compile(&get("item")?)?;
            let ty = Type::List {
                item: Box::new(item),
                min_len: get("min")?.extract()?,
                max_len: get("max")?.extract()?,
            };
            (ty, Builder::List(Box::new(build)))
        }
        "object" => {
            let mut fields = Vec::new();
            let mut builders = Vec::new();
            for field in get("fields")?.try_iter()? {
                let field = field?;
                let name = field.getattr("name")?.cast_into::<PyString>()?;
                let (ty, build) = compile(&field.getattr("shape")?)?;
                let required = field.getattr("required")?.extract()?;
                let default = if required {
                    None
                } else {
                    default_json(&get("build")?, &name)?
                };
                fields.push(Field {
                    name: name.to_str()?.into(),
                    ty,
                    required,
                    default,
                });
                builders.push((name.unbind(), build));
            }
            let build = Builder::Object(get("build")?.unbind(), builders);
            (Type::Object(fields), build)
        }
        "union" => {
            let mut types = Vec::new();
            let mut builders = Vec::new();
            for member in get("members")?.try_iter()? {
                let (ty, build) = compile(&member?)?;
                builders.push((ty.json_kind(), build));
                types.push(ty);
            }
            (Type::Union(types), Builder::Union(builders))
        }
        other => return Err(PyValueError::new_err(format!("unknown shape {other}"))),
    };
    let ty = if get("nullable")?.extract()? {
        Type::Nullable(Box::new(ty))
    } else {
        ty
    };
    Ok((ty, builder))
}

/// The default of a dataclass field as JSON, made once. None when it cannot
/// be written as JSON: then a field that was left out stays out.
fn default_json(
    class: &Bound<'_, PyAny>,
    name: &Bound<'_, PyString>,
) -> PyResult<Option<Box<[u8]>>> {
    let py = class.py();
    // A dict-shaped record leaves omitted arguments for the caller to default.
    if class.is(py.get_type::<PyDict>()) {
        return Ok(None);
    }
    let dataclasses = py.import("dataclasses")?;
    let missing = dataclasses.getattr("MISSING")?;
    for field in dataclasses.call_method1("fields", (class,))?.try_iter()? {
        let field = field?;
        if !field.getattr("name")?.eq(name)? {
            continue;
        }
        let mut value = field.getattr("default")?;
        if value.is(&missing) {
            let factory = field.getattr("default_factory")?;
            if factory.is(&missing) {
                return Ok(None);
            }
            value = factory.call0()?;
        }
        return Ok(Encoder::default()
            .encode(&value)
            .ok()
            .map(Vec::into_boxed_slice));
    }
    Ok(None)
}

fn text_rule(
    format: &str,
    schemes: Vec<String>,
    pattern: &str,
) -> PyResult<Option<Arc<TextRule>>> {
    TextRule::new(format, schemes, pattern).map_err(PyValueError::new_err)
}

/// Whether `text` keeps the format and pattern of a `str`. A rule that cannot
/// be used raises ValueError, so Python can stop the start.
#[pyfunction]
pub(crate) fn text_fits(
    format: &str,
    schemes: Vec<String>,
    pattern: &str,
    text: &str,
) -> PyResult<bool> {
    Ok(text_rule(format, schemes, pattern)?.is_none_or(|rule| rule.fits(text)))
}

type Checked<'py> = (Option<Bound<'py, PyAny>>, Vec<(String, String)>);

/// The object that `shape` makes from JSON, or every (field, problem).
#[pyfunction]
pub(crate) fn check<'py>(shape: &Bound<'py, PyAny>, json: &str) -> PyResult<Checked<'py>> {
    let (ty, builder) = compile(shape)?;
    match parse_json(&ty, json.as_bytes()) {
        Ok(data) => Ok((Some(builder.data(shape.py(), &data)?), Vec::new())),
        Err(problems) => {
            let problems = problems.into_iter().map(|p| (p.field, p.message));
            Ok((None, problems.collect()))
        }
    }
}

impl Builder {
    pub(crate) fn value<'py>(&self, py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
        let plain = match value {
            Value::Null => return Ok(py.None().into_bound(py)),
            Value::Bool(flag) => flag.into_bound_py_any(py)?,
            Value::Int(n) => n.into_bound_py_any(py)?,
            Value::Float(x) => x.into_bound_py_any(py)?,
            Value::Text(text) => text.as_ref().into_bound_py_any(py)?,
        };
        match self {
            Self::Plain => Ok(plain),
            Self::FromText(build) => build.bind(py).call1((plain,)),
            Self::Choice(members) => members.bind(py).get_item(plain)?.ok_or_else(mismatch),
            Self::Union(members) => match value {
                Value::Null => Ok(py.None().into_bound(py)),
                _ => member(members, data_kind_of(value))?.value(py, value),
            },
            Self::List(_) | Self::Object(..) => Err(mismatch()),
        }
    }

    pub(crate) fn data<'py>(&self, py: Python<'py>, data: &Data) -> PyResult<Bound<'py, PyAny>> {
        match (data, self) {
            (Data::Value(Value::Null), _) => Ok(py.None().into_bound(py)),
            (_, Self::Union(members)) => member(members, data_kind(data))?.data(py, data),
            (Data::Value(value), _) => self.value(py, value),
            (Data::List(items), Self::List(build)) => {
                let items = items
                    .iter()
                    .map(|item| build.data(py, item))
                    .collect::<PyResult<Vec<_>>>()?;
                Ok(PyList::new(py, items)?.into_any())
            }
            (Data::Object(values), Self::Object(class, fields)) => {
                let arguments = PyDict::new(py);
                for (value, (name, build)) in values.iter().zip(fields) {
                    if let Some(value) = value {
                        arguments.set_item(name, build.data(py, value)?)?;
                    }
                }
                class.bind(py).call((), Some(&arguments))
            }
            _ => Err(mismatch()),
        }
    }
}

/// The builder of the union member that reads this JSON kind.
fn member<'a>(members: &'a [(&'static str, Builder)], kind: &str) -> PyResult<&'a Builder> {
    members
        .iter()
        .find(|(member, _)| *member == kind)
        .map(|(_, build)| build)
        .ok_or_else(mismatch)
}

fn data_kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) | Value::Float(_) => "number",
        Value::Text(_) => "text",
    }
}

/// The validator and the builder come from one shape, so this is a bug.
fn mismatch() -> PyErr {
    PyRuntimeError::new_err("a checked value does not fit its builder")
}
