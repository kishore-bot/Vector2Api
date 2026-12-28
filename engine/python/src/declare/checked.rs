//! A check over several fields: what `__post_init__` raises while the request
//! body is built is a 422, one entry of `fields` for each object that refuses.
//! Only a body that holds such a class is built here; `Builder::data` builds the
//! others, and costs what it did before.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};
use v2_schema::{Data, MAX_PROBLEMS, Value, data_kind};

use super::build::{Builder, member};

/// Why a value was not made: a fault, or the places and texts of the refusals.
enum Stop {
    Fault(PyErr),
    Refused(Vec<(String, String)>),
}

impl From<PyErr> for Stop {
    fn from(error: PyErr) -> Self {
        Self::Fault(error)
    }
}

impl Builder {
    /// Whether a class with `__post_init__` is somewhere inside. Asked once, at
    /// the start.
    pub fn has_checks(&self) -> bool {
        match self {
            Self::Object(_, fields, checks, _) => *checks || fields.iter().any(|(_, one)| one.has_checks()),
            Self::List(one) | Self::Many(one) | Self::Set(one, _) => one.has_checks(),
            Self::Tuple(places) => places.iter().any(Self::has_checks),
            Self::Union(members) => members.iter().any(|(_, one)| one.has_checks()),
            Self::Plain | Self::Secret | Self::FromText(_) | Self::Duration | Self::Choice(_) => false,
        }
    }

    /// Whether a `Secret` is somewhere inside.
    pub fn has_secret(&self) -> bool {
        match self {
            Self::Secret => true,
            Self::Object(_, fields, ..) => fields.iter().any(|(_, one)| one.has_secret()),
            Self::List(one) | Self::Many(one) | Self::Set(one, _) => one.has_secret(),
            Self::Tuple(places) => places.iter().any(Self::has_secret),
            Self::Union(members) => members.iter().any(|(_, one)| one.has_secret()),
            Self::Plain | Self::FromText(_) | Self::Duration | Self::Choice(_) => false,
        }
    }

    /// [`Builder::data`] for a body with checks. A refusal is raised as
    /// `Invalid`, with the place of each object that refused.
    pub fn checked_data<'py>(&self, py: Python<'py>, data: &Data) -> PyResult<Bound<'py, PyAny>> {
        self.checked_in(py, data, "body")
    }

    /// The same for another part of the request, such as a filter of the query.
    pub fn checked_in<'py>(&self, py: Python<'py>, data: &Data, part: &str) -> PyResult<Bound<'py, PyAny>> {
        match self.build(py, data) {
            Ok(value) => Ok(value),
            Err(Stop::Fault(error)) => Err(error),
            Err(Stop::Refused(found)) => Err(invalid(py, part, found)?),
        }
    }

    fn build<'py>(&self, py: Python<'py>, data: &Data) -> Result<Bound<'py, PyAny>, Stop> {
        match (data, self) {
            (Data::Value(Value::Null), _) => Ok(py.None().into_bound(py)),
            (_, Self::Union(members)) => member(members, data_kind(data))?.build(py, data),
            (Data::List(items), Self::List(one)) => {
                let made = all(items.iter().map(|item| (one.as_ref(), item)), py)?;
                Ok(PyList::new(py, made)?.into_any())
            }
            (Data::List(items), Self::Many(one)) => {
                let made = all(items.iter().map(|item| (one.as_ref(), item)), py)?;
                Ok(PyTuple::new(py, made)?.into_any())
            }
            (Data::List(items), Self::Tuple(places)) => {
                let made = all(places.iter().zip(items.iter()), py)?;
                Ok(PyTuple::new(py, made)?.into_any())
            }
            (Data::Object(values), Self::Object(class, fields, checks, said)) => {
                let arguments = PyDict::new(py);
                let mut refused = Vec::new();
                for ((value, (name, one)), said) in values.iter().zip(fields).zip(said.iter()) {
                    let Some(value) = value else { continue };
                    match one.build(py, value) {
                        Ok(made) => arguments.set_item(name, made)?,
                        Err(Stop::Refused(found)) => {
                            refused.extend(found.into_iter().map(|(at, text)| (join(said, &at), text)));
                        }
                        Err(fault) => return Err(fault),
                    }
                }
                if !refused.is_empty() {
                    return Err(Stop::Refused(refused));
                }
                class.bind(py).call((), Some(&arguments)).map_err(|error| match *checks && refuses(py, &error) {
                    true => Stop::Refused(vec![(String::new(), error.value(py).to_string())]),
                    false => Stop::Fault(error),
                })
            }
            _ => Ok(self.data(py, data)?),
        }
    }
}

/// What `__post_init__` of a form class raised, as the 422 of a form.
pub(crate) fn check_refusal(py: Python<'_>, checks: bool, error: PyErr) -> PyErr {
    if !(checks && refuses(py, &error)) {
        return error;
    }
    let found = vec![(String::new(), error.value(py).to_string())];
    invalid(py, "form", found).unwrap_or_else(|failed| failed)
}

/// Every item, also after one that refused, so that all are told at once.
fn all<'a, 'py>(
    items: impl Iterator<Item = (&'a Builder, &'a Data)>,
    py: Python<'py>,
) -> Result<Vec<Bound<'py, PyAny>>, Stop> {
    let (mut made, mut refused) = (Vec::new(), Vec::new());
    for (at, (one, item)) in items.enumerate() {
        match one.build(py, item) {
            Ok(value) => made.push(value),
            Err(Stop::Refused(found)) => {
                let place = format!("[{at}]");
                refused.extend(found.into_iter().map(|(below, text)| (join(&place, &below), text)));
                if refused.len() >= MAX_PROBLEMS {
                    break;
                }
            }
            Err(fault) => return Err(fault),
        }
    }
    match refused.is_empty() {
        true => Ok(made),
        false => Err(Stop::Refused(refused)),
    }
}

/// Such as `items[2].price`.
fn join(name: &str, below: &str) -> String {
    match below.chars().next() {
        None => name.to_owned(),
        Some('[') => format!("{name}{below}"),
        Some(_) => format!("{name}.{below}"),
    }
}

/// `ValueError` and `Invalid` say that the values are wrong. Anything else is a
/// fault of the app.
fn refuses(py: Python<'_>, error: &PyErr) -> bool {
    error.is_instance_of::<PyValueError>(py)
        || py
            .import("vector2.errors")
            .and_then(|errors| errors.getattr("Invalid"))
            .is_ok_and(|class| error.value(py).is_instance(&class).unwrap_or(false))
}

/// The answer of the engine to wrong input, as an error of the request, so that
/// `@on_error(Invalid)` gets it.
fn invalid(py: Python<'_>, part: &str, found: Vec<(String, String)>) -> PyResult<PyErr> {
    let errors = py.import("vector2.errors")?;
    let class = errors.getattr("Problem")?;
    let fields = PyList::empty(py);
    for (field, message) in found.into_iter().take(MAX_PROBLEMS) {
        fields.append(class.call1((part, field, "check", message))?)?;
    }
    let kwargs = PyDict::new(py);
    kwargs.set_item("fields", fields)?;
    let made = errors.getattr("Invalid")?.call(("the request is not valid",), Some(&kwargs))?;
    Ok(PyErr::from_value(made))
}
