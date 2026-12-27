//! The type a route promises to answer, compiled once. A value of another class,
//! such as a table row, gives only the promised fields; nothing that was not
//! promised leaves.

use std::sync::{Arc, OnceLock};

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple, PyType};
use v2_schema::json;

use super::encode::Encoder;
use crate::declare::Tools;

/// Only types that hold a dataclass have one; all others are written as they are.
pub(crate) enum Promise {
    Class(Arc<Class>),
    List(Box<Promise>),
    Tuple(Vec<Option<Promise>>),
    /// The members that hold a dataclass; the others are written as they are.
    Union(Vec<Promise>),
}

pub(crate) struct Class {
    class: Py<PyType>,
    /// Filled after the class is known, so a class may hold itself.
    fields: OnceLock<Vec<Field>>,
}

struct Field {
    /// The JSON key with its `:`.
    key: Box<[u8]>,
    name: Py<PyString>,
    inner: Option<Promise>,
    /// What a value of an object of another class may be. None: not asked.
    kinds: Option<Py<PyTuple>>,
    nullable: bool,
}

/// The classes that are built already, by the hint that named them.
type Known<'py> = Vec<(Bound<'py, PyAny>, Arc<Class>)>;
/// Type variables of a generic class and what stands for them.
type Env<'py> = Vec<(Bound<'py, PyAny>, Bound<'py, PyAny>)>;

impl Promise {
    /// The promise of a return type. None when it holds no dataclass.
    pub(crate) fn of<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, place: &str) -> PyResult<Option<Self>> {
        build(tools, hint, place, &Env::new(), &mut Known::new(), 0)
    }
}

fn build<'py>(
    tools: &Tools<'py>,
    hint: &Bound<'py, PyAny>,
    place: &str,
    env: &Env<'py>,
    known: &mut Known<'py>,
    depth: usize,
) -> PyResult<Option<Promise>> {
    let hint = filled(tools, hint, env)?;
    // A generic that grows with each level has no end.
    if depth > 24 {
        crate::errors::stop!("{place}: the answer type is nested too deeply to be checked");
    }
    let origin = tools.origin(&hint)?;
    if let Some(origin) = &origin
        && origin.is(&tools.union)
    {
        let (mut members, mut others) = (Vec::new(), 0);
        for member in tools.args(&hint)? {
            let none = member.is_none() || is_none_type(&member);
            match build(tools, &member, place, env, known, depth + 1)? {
                Some(one) => members.push(one),
                None if !none => others += 1,
                None => {}
            }
        }
        // `T | None` is `T`; `T | str` must still let a text through.
        return Ok(match members.len() {
            0 => None,
            1 if others == 0 => members.pop(),
            _ => Some(Promise::Union(members)),
        });
    }
    let args = match &origin {
        Some(_) => tools.args(&hint)?,
        None => Vec::new(),
    };
    let base = origin.clone().unwrap_or_else(|| hint.clone());
    let Ok(class) = base.cast::<PyType>() else { return Ok(None) };
    if tools.is_dataclass(&base)? {
        // The type variables are filled in, so `Page[A]` and `Page[B]` differ here.
        if let Some((_, class)) = known.iter().find(|one| one.0.eq(&hint).unwrap_or(false)) {
            return Ok(Some(Promise::Class(class.clone())));
        }
        let made = Arc::new(Class { class: class.clone().unbind(), fields: OnceLock::new() });
        known.push((hint.clone(), made.clone()));
        let mut inner = Env::new();
        if !args.is_empty() {
            let parameters = class.getattr("__type_params__")?.try_iter()?;
            for (parameter, argument) in parameters.zip(&args) {
                inner.push((parameter?, filled(tools, argument, env)?));
            }
        }
        inherited(tools, class, &mut inner)?;
        let mut fields = Vec::new();
        for field in tools.dataclasses.call_method1("fields", (class,))?.try_iter()? {
            let name: Bound<'py, PyString> = field?.getattr("name")?.cast_into()?;
            let text = name.to_str()?.to_owned();
            let Some(hint) = tools.hints(&base, place)?.get_item(&text)? else {
                crate::errors::stop!("{place}: {}.{text} needs a type", class.name()?);
            };
            let mut key = Vec::new();
            json::write_str(&mut key, &text);
            key.push(b':');
            let (kinds, nullable) = kinds_of(tools, &hint, &inner)?;
            fields.push(Field {
                key: key.into(),
                name: name.unbind(),
                inner: build(tools, &hint, place, &inner, known, depth + 1)?,
                kinds,
                nullable,
            });
        }
        let _ = made.fields.set(fields);
        return Ok(Some(Promise::Class(made)));
    }
    let items: Vec<_> = args.iter().filter(|one| !one.is_instance_of::<pyo3::types::PyEllipsis>()).collect();
    let tuple = tools.py.import("builtins")?.getattr("tuple")?;
    if base.is(&tuple) && items.len() == args.len() {
        let mut members = Vec::new();
        for item in &items {
            members.push(build(tools, item, place, env, known, depth + 1)?);
        }
        return Ok(members.iter().any(Option::is_some).then_some(Promise::Tuple(members)));
    }
    // `list[T]`, `tuple[T, ...]`, `Sequence[T]`; of a stream the items.
    Ok(match items.as_slice() {
        [item] => build(tools, item, place, env, known, depth + 1)?.map(|one| Promise::List(Box::new(one))),
        _ => None,
    })
}

/// The type behind aliases, `Annotated` and type variables.
fn real<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, env: &Env<'py>) -> PyResult<Bound<'py, PyAny>> {
    let mut hint = hint.clone();
    loop {
        if let Some(value) = tools.aliased(&hint)? {
            hint = value;
        } else if tools.is_origin(&hint, &tools.annotated)? {
            hint = tools.args(&hint)?.remove(0);
        } else if let Some((_, value)) = env.iter().find(|one| one.0.is(&hint)) {
            return Ok(value.clone());
        } else if let Some(origin) = tools.origin(&hint)?
            && let Some(value) = tools.aliased(&origin)?
        {
            hint = value.get_item(PyTuple::new(tools.py, tools.args(&hint)?)?)?;
        } else {
            return Ok(hint);
        }
    }
}

/// `real`, with the type variables inside it filled in too: `list[T]`.
fn filled<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, env: &Env<'py>) -> PyResult<Bound<'py, PyAny>> {
    let hint = real(tools, hint, env)?;
    if env.is_empty() || tools.origin(&hint)?.is_none() {
        return Ok(hint);
    }
    let Some(parameters) = hint.getattr_opt("__parameters__")? else { return Ok(hint) };
    let mut found = false;
    let mut values = Vec::new();
    for parameter in parameters.try_iter()? {
        let parameter = parameter?;
        let value = env.iter().find(|one| one.0.is(&parameter));
        found |= value.is_some();
        values.push(value.map_or(parameter, |one| one.1.clone()));
    }
    match found {
        true => hint.get_item(PyTuple::new(tools.py, values)?),
        false => Ok(hint),
    }
}

/// `class Rows(Page[Row])`: what the classes above it were given.
fn inherited<'py>(tools: &Tools<'py>, class: &Bound<'py, PyType>, env: &mut Env<'py>) -> PyResult<()> {
    for one in class.getattr("__mro__")?.try_iter()? {
        let namespace = one?.getattr("__dict__")?;
        if !namespace.contains("__orig_bases__")? {
            continue;
        }
        for base in namespace.get_item("__orig_bases__")?.try_iter()? {
            let base = base?;
            let Some(origin) = tools.origin(&base)? else { continue };
            let Some(parameters) = origin.getattr_opt("__type_params__")? else { continue };
            for (parameter, argument) in parameters.try_iter()?.zip(tools.args(&base)?) {
                let argument = filled(tools, &argument, env)?;
                env.push((parameter?, argument));
            }
        }
    }
    Ok(())
}

fn kinds_of<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, env: &Env<'py>) -> PyResult<(Option<Py<PyTuple>>, bool)> {
    let mut hint = real(tools, hint, env)?;
    let mut nullable = false;
    if tools.is_origin(&hint, &tools.union)? {
        let all = tools.args(&hint)?;
        let count = all.len();
        let mut members: Vec<_> = all.into_iter().filter(|one| !one.is_none() && !is_none_type(one)).collect();
        nullable = members.len() != count;
        if members.len() != 1 {
            return Ok((None, nullable));
        }
        hint = real(tools, &members.remove(0), env)?;
    }
    let base = tools.origin(&hint)?.unwrap_or(hint);
    let builtins = tools.py.import("builtins")?;
    let named = |names: &[&str]| names.iter().map(|name| builtins.getattr(*name)).collect::<PyResult<Vec<_>>>();
    let kinds = if base.is(&builtins.getattr("float")?) {
        named(&["float", "int"])?
    } else if base.is(&builtins.getattr("list")?) || base.is(&builtins.getattr("tuple")?) {
        named(&["list", "tuple"])?
    } else if named(&["bool", "int", "str", "bytes"])?.iter().any(|one| one.is(&base))
        || [&tools.date, &tools.datetime, &tools.uuid, &tools.decimal].iter().any(|one| base.is(*one))
        || base.cast::<PyType>().is_ok_and(|one| one.is_subclass(&tools.enum_class).unwrap_or(false))
    {
        vec![base.clone()]
    } else {
        // A dataclass is checked field by field; a Literal or a Secret is not.
        return Ok((None, nullable));
    };
    Ok((Some(PyTuple::new(tools.py, kinds)?.unbind()), nullable))
}

fn is_none_type(hint: &Bound<'_, PyAny>) -> bool {
    hint.cast::<PyType>().is_ok_and(|one| one.is(hint.py().None().bind(hint.py()).get_type()))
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
                    None if !value.hasattr("__dataclass_fields__")? && value.cast::<PyDict>().is_err() => {
                        self.write_value::<MAX>(out, value, depth)?;
                    }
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
