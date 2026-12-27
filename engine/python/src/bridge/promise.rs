//! Writes an answer as the type that its route promises. A value of another
//! class, such as a table row, gives only the promised fields; nothing that was
//! not promised leaves.

use std::sync::{Arc, OnceLock};

use pyo3::exceptions::PyValueError;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};

use super::encode::Encoder;

/// What a place of an answer may hold. A type that does not say, such as
/// `object`, has none and is written as it is.
pub(crate) enum Promise {
    /// Texts, numbers and lists of them: no object with fields.
    Bare,
    Class(Arc<Class>),
    List(Box<Promise>),
    Tuple(Vec<Option<Promise>>),
    /// The members that hold a dataclass; the others are written as they are.
    Union(Vec<Promise>),
}

pub(crate) struct Class {
    pub(crate) class: Py<PyType>,
    /// Filled after the class is known, so a class may hold itself.
    pub(crate) fields: OnceLock<Vec<Field>>,
}

pub(crate) struct Field {
    /// The JSON key with its `:`.
    pub(crate) key: Box<[u8]>,
    pub(crate) name: Py<PyString>,
    pub(crate) inner: Option<Promise>,
    /// What a value of an object of another class may be. None: not asked.
    pub(crate) kinds: Option<Py<PyTuple>>,
    pub(crate) nullable: bool,
}

impl Encoder {
    /// Writes `value` as the promised type.
    pub(crate) fn encode_promised(&self, value: &Bound<'_, PyAny>, promise: &Promise) -> PyResult<Vec<u8>> {
        let mut out = Vec::with_capacity(256);
        self.promised::<{ usize::MAX }>(&mut out, value, promise, 0)?;
        Ok(out)
    }

    pub(crate) fn promised<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
        promise: &Promise,
        depth: usize,
    ) -> PyResult<()> {
        if depth > 64 {
            return Err(PyValueError::new_err("the result is nested deeper than 64 levels"));
        }
        if value.is_none() {
            out.extend_from_slice(b"null");
            return Ok(());
        }
        match promise {
            Promise::Bare => self.bare::<MAX>(out, value, depth)?,
            Promise::Class(class) => self.object::<MAX>(out, value, class, depth)?,
            Promise::List(item) => {
                self.sequence::<MAX>(out, value, depth, |_| Some(Some(&**item)))?;
            }
            Promise::Tuple(members) => {
                self.sequence::<MAX>(out, value, depth, |at| members.get(at).map(Option::as_ref))?;
            }
            Promise::Union(members) => {
                let ty = value.get_type();
                let exact = members.iter().find(|one| matches!(one, Promise::Class(class) if ty.is(&class.class)));
                let kind = value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>();
                let found = exact.or_else(|| {
                    members.iter().find(|one| match one {
                        Promise::Class(class) => value.is_instance(class.class.bind(value.py())).unwrap_or(false),
                        _ => kind,
                    })
                });
                match found {
                    Some(member) => self.promised::<MAX>(out, value, member, depth)?,
                    // A member without a dataclass, such as `str`. An answer is never a
                    // dict, which could hold anything.
                    None if !is_object(value)? => self.write_value::<MAX>(out, value, depth)?,
                    None => match members.as_slice() {
                        [only @ Promise::Class(_)] => self.promised::<MAX>(out, value, only, depth)?,
                        _ => {
                            return Err(PyValueError::new_err(format!(
                                "a {} is none of the types that the route promises",
                                ty.name()?
                            )));
                        }
                    },
                }
            }
        }
        if out.len() > MAX {
            return Err(PyValueError::new_err("an event exceeds the stream frame limit"));
        }
        Ok(())
    }

    /// A place that promises no object: a row that stands here would send all
    /// of its fields.
    fn bare<const MAX: usize>(&self, out: &mut Vec<u8>, value: &Bound<'_, PyAny>, depth: usize) -> PyResult<()> {
        if depth > 64 {
            return Err(PyValueError::new_err("the result is nested deeper than 64 levels"));
        }
        if let Ok(list) = value.cast::<PyList>() {
            self.items::<MAX>(out, list.iter(), depth, |_| Some(Some(&Promise::Bare)))
        } else if let Ok(tuple) = value.cast::<PyTuple>() {
            self.items::<MAX>(out, tuple.iter(), depth, |_| Some(Some(&Promise::Bare)))
        } else if is_object(value)? {
            Err(PyValueError::new_err(format!(
                "the route promises no object here, and the method returned a {}",
                value.get_type().name()?
            )))
        } else {
            self.write_value::<MAX>(out, value, depth)
        }
    }

    fn sequence<'p, const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
        depth: usize,
        at: impl Fn(usize) -> Option<Option<&'p Promise>>,
    ) -> PyResult<()> {
        if let Ok(list) = value.cast::<PyList>() {
            self.items::<MAX>(out, list.iter(), depth, at)
        } else if let Ok(tuple) = value.cast::<PyTuple>() {
            self.items::<MAX>(out, tuple.iter(), depth, at)
        } else {
            Err(PyValueError::new_err(format!(
                "the route promises a list, and the method returned a {}",
                value.get_type().name()?
            )))
        }
    }

    fn items<'p, 'py, const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        items: impl Iterator<Item = Bound<'py, PyAny>>,
        depth: usize,
        at: impl Fn(usize) -> Option<Option<&'p Promise>>,
    ) -> PyResult<()> {
        out.push(b'[');
        for (place, item) in items.enumerate() {
            if place > 0 {
                out.push(b',');
            }
            match at(place) {
                Some(Some(promise)) => self.promised::<MAX>(out, &item, promise, depth + 1)?,
                Some(None) => self.write_value::<MAX>(out, &item, depth + 1)?,
                None => return Err(PyValueError::new_err("the tuple has more items than the route promises")),
            }
        }
        out.push(b']');
        Ok(())
    }

    fn object<const MAX: usize>(
        &self,
        out: &mut Vec<u8>,
        value: &Bound<'_, PyAny>,
        class: &Class,
        depth: usize,
    ) -> PyResult<()> {
        let py = value.py();
        let exact = value.get_type().is(&class.class);
        out.push(b'{');
        for (at, field) in class.fields.get().into_iter().flatten().enumerate() {
            if at > 0 {
                out.push(b',');
            }
            out.extend_from_slice(&field.key);
            let name = field.name.bind(py);
            let item = match value.getattr(name) {
                Ok(item) => item,
                Err(_) => {
                    return Err(PyValueError::new_err(format!(
                        "the answer promises {}.{name}, and the {} that the method returned has no {name}",
                        class.class.bind(py).name()?,
                        value.get_type().name()?
                    )));
                }
            };
            if !exact && let Some(kinds) = &field.kinds {
                let fits = match item.is_none() {
                    true => field.nullable,
                    false => item.is_instance(kinds.bind(py))?,
                };
                if !fits {
                    return Err(PyValueError::new_err(format!(
                        "the answer promises another type for {}.{name}: the {} that the method returned \
                         has a {} there",
                        class.class.bind(py).name()?,
                        value.get_type().name()?,
                        item.get_type().name()?
                    )));
                }
            }
            match &field.inner {
                Some(promise) => self.promised::<MAX>(out, &item, promise, depth + 1)?,
                None => self.write_value::<MAX>(out, &item, depth + 1)?,
            }
        }
        out.push(b'}');
        Ok(())
    }
}

/// A dict or a dataclass: it has fields of its own.
fn is_object(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    let scalar = value.is_exact_instance_of::<PyString>()
        || value.is_exact_instance_of::<PyInt>()
        || value.is_exact_instance_of::<PyBool>()
        || value.is_exact_instance_of::<PyFloat>()
        || value.is_exact_instance_of::<PyBytes>()
        || value.is_none();
    Ok(!scalar && (value.cast::<PyDict>().is_ok() || value.hasattr(intern!(value.py(), "__dataclass_fields__"))?))
}
