//! Writes Python results as JSON, in the form that `v2_schema` reads.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};
use v2_schema::{base64url, json};

use super::promise::Promise;
use super::kinds::{delta_text, in_order};

/// Deeper values are refused. This also stops on values that contain themselves.
const MAX_DEPTH: usize = 64;

/// How values of one class are written.
struct Plan {
    /// Keeps the type alive, so its address stays unique.
    _type: Py<PyType>,
    form: Form,
}

enum Form {
    /// Field names of a dataclass, with the JSON key already written.
    Fields(Vec<(Box<[u8]>, Py<PyString>)>),
    /// The value of an enum member.
    Enum,
    /// `isoformat()`
    Date,
    /// `isoformat()`, and an offset is required.
    DateTime,
    /// `isoformat()`, and no time zone.
    TimeOfDay,
    /// `PT1H30M`
    Duration,
    /// A list of its items in order.
    Set,
    /// `str()`
    Uuid,
    /// Plain digits in quotes.
    Decimal,
}

#[derive(Default)]
pub(crate) struct Encoder {
    /// By type address.
    plans: Mutex<HashMap<usize, Arc<Plan>>>,
}

impl Encoder {
    pub(crate) fn encode(&self, value: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
        let mut out = Vec::with_capacity(256);
        self.encode_into(&mut out, value)?;
        Ok(out)
    }

    /// `value` as `promise` says, or as it is where a type promises nothing.
    pub(crate) fn encode_as(&self, value: &Bound<'_, PyAny>, promise: Option<&Promise>) -> PyResult<Vec<u8>> {
        match promise {
            Some(promise) => self.encode_promised(value, promise),
            None => self.encode(value),
        }
    }

    pub(crate) fn encode_into(&self, out: &mut Vec<u8>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        self.encode_bounded::<{ usize::MAX }>(out, value)
    }

    pub(crate) fn encode_bounded<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        self.write::<MAX>(out, value, 0)
    }

    /// A value inside a promised one, written as it is.
    pub(super) fn write_value<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
        depth: usize,
    ) -> PyResult<()> {
        self.write::<MAX>(out, value, depth)
    }

    /// A value where the route promises no object: a row that stands there
    /// would send all of its fields, so a dict or a dataclass is refused.
    pub(super) fn write_bare<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
        depth: usize,
    ) -> PyResult<()> {
        if value.is_exact_instance_of::<PyString>()
            || value.is_exact_instance_of::<PyInt>()
            || value.is_exact_instance_of::<PyBool>()
            || value.is_exact_instance_of::<PyFloat>()
            || value.is_exact_instance_of::<PyBytes>()
            || value.is_none()
        {
            return self.write::<MAX>(out, value, depth);
        }
        if depth > MAX_DEPTH {
            return Err(PyValueError::new_err("the result is nested too deeply"));
        }
        if let Ok(list) = value.cast_exact::<PyList>() {
            return self.write_bare_items::<MAX>(out, list.iter(), depth);
        }
        if let Ok(tuple) = value.cast_exact::<PyTuple>() {
            return self.write_bare_items::<MAX>(out, tuple.iter(), depth);
        }
        if value.cast::<PyDict>().is_err() {
            let plan = self.plan(&value.get_type())?;
            if matches!(plan.form, Form::Set) {
                // Its items promise no object either.
                return self.write_bare_items::<MAX>(out, in_order(value)?.iter(), depth);
            }
            if !matches!(plan.form, Form::Fields(_)) {
                return self.write::<MAX>(out, &simplify(&plan.form, value)?, depth + 1);
            }
        }
        Err(PyValueError::new_err(format!(
            "the route promises no object here, and the method returned a {}",
            value.get_type().name()?
        )))
    }

    fn write_bare_items<'py, const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        items: impl Iterator<Item = Bound<'py, PyAny>>,
        depth: usize,
    ) -> PyResult<()> {
        out.push(b'[');
        for (i, item) in items.enumerate() {
            if i > 0 {
                out.push(b',');
            }
            self.write_bare::<MAX>(out, &item, depth + 1)?;
        }
        out.push(b']');
        check_size::<MAX>(out.len())
    }

    fn write<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
        depth: usize,
    ) -> PyResult<()> {
        if depth > MAX_DEPTH {
            return Err(PyValueError::new_err(format!(
                "the result is nested deeper than {MAX_DEPTH} levels"
            )));
        }
        if let Ok(text) = value.cast_exact::<PyString>() {
            write_string::<MAX>(out, text.to_str()?)?;
        } else if let Ok(number) = value.cast_exact::<PyInt>() {
            match number.extract::<i64>() {
                Ok(n) => json::write_value(out, &v2_schema::Value::Int(n)),
                // Larger than 64 bits. JSON has no size limit.
                Err(_) => {
                    let text = number.str()?;
                    let bytes = text.to_str()?.as_bytes();
                    check_size::<MAX>(out.len().saturating_add(bytes.len()))?;
                    out.extend_from_slice(bytes);
                }
            }
        } else if let Ok(raw) = value.cast_exact::<PyBytes>() {
            let raw = raw.as_bytes();
            check_size::<MAX>(out.len().saturating_add(raw.len().div_ceil(3) * 4))?;
            base64url::write_bytes(out, raw);
        } else if value.is_none() {
            out.extend_from_slice(b"null");
        } else if let Ok(flag) = value.cast_exact::<PyBool>() {
            out.extend_from_slice(if flag.is_true() { b"true" } else { b"false" });
        } else if let Ok(list) = value.cast_exact::<PyList>() {
            self.write_items::<MAX>(out, list.iter(), depth)?;
        } else if let Ok(tuple) = value.cast_exact::<PyTuple>() {
            self.write_items::<MAX>(out, tuple.iter(), depth)?;
        } else if let Ok(dict) = value.cast_exact::<PyDict>() {
            self.write_dict::<MAX>(out, dict, depth)?;
        } else if let Ok(number) = value.cast_exact::<PyFloat>() {
            let number = number.value();
            if !number.is_finite() {
                return Err(PyValueError::new_err("JSON has no NaN or infinity"));
            }
            out.extend_from_slice(ryu::Buffer::new().format_finite(number).as_bytes());
        } else {
            self.write_object::<MAX>(out, value, depth)?;
        }
        check_size::<MAX>(out.len())
    }

    fn write_items<'py, const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        items: impl Iterator<Item = Bound<'py, PyAny>>,
        depth: usize,
    ) -> PyResult<()> {
        out.push(b'[');
        for (i, item) in items.enumerate() {
            if i > 0 {
                out.push(b',');
            }
            self.write::<MAX>(out, &item, depth + 1)?;
        }
        out.push(b']');
        Ok(())
    }

    fn write_dict<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        dict: &Bound<'_, PyDict>,
        depth: usize,
    ) -> PyResult<()> {
        out.push(b'{');
        for (i, (key, value)) in dict.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            let key = key
                .cast_exact::<PyString>()
                .map_err(|_| PyTypeError::new_err("JSON object keys must be str"))?;
            write_string::<MAX>(out, key.to_str()?)?;
            out.push(b':');
            self.write::<MAX>(out, &value, depth + 1)?;
        }
        out.push(b'}');
        Ok(())
    }

    fn write_object<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
        depth: usize,
    ) -> PyResult<()> {
        let plan = self.plan(&value.get_type())?;
        let Form::Fields(fields) = &plan.form else {
            return self.write::<MAX>(out, &simplify(&plan.form, value)?, depth + 1);
        };
        out.push(b'{');
        for (i, (key, name)) in fields.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            check_size::<MAX>(out.len().saturating_add(key.len()))?;
            out.extend_from_slice(key);
            self.write::<MAX>(out, &value.getattr(name.bind(value.py()))?, depth + 1)?;
        }
        out.push(b'}');
        Ok(())
    }

    fn plan(&self, ty: &Bound<'_, PyType>) -> PyResult<Arc<Plan>> {
        let address = ty.as_ptr() as usize;
        if let Some(plan) = self.plans.lock().unwrap().get(&address) {
            return Ok(plan.clone());
        }
        let py = ty.py();
        let plan = Arc::new(Plan {
            _type: ty.clone().unbind(),
            form: form_of(py, ty)?,
        });
        let previous = self.plans.lock().unwrap().insert(address, plan.clone());
        drop(previous);
        Ok(plan)
    }
}

#[inline]
fn check_size<const MAX: usize>(bytes: usize) -> PyResult<()> {
    if bytes > MAX {
        return Err(PyValueError::new_err(
            "an event exceeds the stream frame limit",
        ));
    }
    Ok(())
}

#[inline]
fn write_string<const MAX: usize>(out: &mut Vec<u8>, text: &str) -> PyResult<()> {
    // Give the string writer a bounded input even when every byte needs escaping.
    check_size::<MAX>(out.len().saturating_add(text.len()))?;
    json::write_str(out, text);
    check_size::<MAX>(out.len())
}

fn simplify<'py>(form: &Form, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let py = value.py();
    match form {
        Form::Fields(_) => Err(PyTypeError::new_err("a dataclass is more than one value")),
        Form::Enum => value.getattr(intern!(py, "value")),
        Form::DateTime if value.call_method0(intern!(py, "utcoffset"))?.is_none() => {
            Err(PyValueError::new_err(
                "a datetime without a timezone is ambiguous. Use datetime.now(UTC)",
            ))
        }
        Form::TimeOfDay if !value.getattr(intern!(py, "tzinfo"))?.is_none() => {
            Err(PyValueError::new_err("a time of day has no time zone. Write time(14, 30) without tzinfo"))
        }
        Form::Date | Form::DateTime | Form::TimeOfDay => value.call_method0(intern!(py, "isoformat")),
        Form::Duration => Ok(PyString::new(py, &delta_text(value)?).into_any()),
        Form::Set => Ok(in_order(value)?.into_any()),
        Form::Uuid => Ok(value.str()?.into_any()),
        Form::Decimal => {
            if !value.call_method0(intern!(py, "is_finite"))?.is_truthy()? {
                return Err(PyValueError::new_err("JSON has no NaN or infinity"));
            }
            value.call_method1(intern!(py, "__format__"), (intern!(py, "f"),))
        }
    }
}

fn form_of(py: Python<'_>, ty: &Bound<'_, PyType>) -> PyResult<Form> {
    // `datetime` is also a `date`, so it comes first.
    for (module, name, form) in [
        ("enum", "Enum", Form::Enum),
        ("datetime", "datetime", Form::DateTime),
        ("datetime", "date", Form::Date),
        ("datetime", "time", Form::TimeOfDay),
        ("datetime", "timedelta", Form::Duration),
        ("builtins", "set", Form::Set),
        ("builtins", "frozenset", Form::Set),
        ("uuid", "UUID", Form::Uuid),
        ("decimal", "Decimal", Form::Decimal),
    ] {
        if ty.is_subclass(&py.import(module)?.getattr(name)?)? {
            return Ok(form);
        }
    }
    if !ty.hasattr(intern!(py, "__dataclass_fields__"))? {
        return Err(PyTypeError::new_err(format!(
            "cannot write {} as JSON. Return a dataclass, dict, list, str, int, float, bool, \
             bytes, date, datetime, time, timedelta, set, UUID, Decimal, Enum or None",
            ty.qualname()?
        )));
    }
    py.import("dataclasses")?
        .call_method1("fields", (ty,))?
        .try_iter()?
        .map(|field| {
            let name: Bound<'_, PyString> = field?.getattr("name")?.cast_into()?;
            let mut key = Vec::new();
            json::write_str(&mut key, name.to_str()?);
            key.push(b':');
            Ok((key.into(), name.unbind()))
        })
        .collect::<PyResult<_>>()
        .map(Form::Fields)
}
