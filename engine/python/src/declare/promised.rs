//! The type a route promises to answer, compiled once at the start. See
//! `bridge::promise`, which writes by it.

use std::sync::{Arc, OnceLock};

use pyo3::prelude::*;
use pyo3::types::{PyString, PyTuple, PyType};
use v2_schema::json;

use super::tools::Tools;
use crate::bridge::promise::{Class, Field, Promise};

/// The classes that are built already, by the hint that named them.
type Known<'py> = Vec<(Bound<'py, PyAny>, Arc<Class>)>;
/// Type variables of a generic class and what stands for them.
type Env<'py> = Vec<(Bound<'py, PyAny>, Bound<'py, PyAny>)>;

impl Promise {
    /// The promise of a return type. None when the type does not say what it holds.
    pub(crate) fn of<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, place: &str) -> PyResult<Option<Self>> {
        build(tools, hint, place, &Env::new(), &mut Known::new(), 0)
    }

    /// The promise of one item of a stream: of `T` in `AsyncIterator[T]`, also when
    /// the return type is a name for it (`type Feed = AsyncIterator[T]`).
    pub(crate) fn of_item<'py>(tools: &Tools<'py>, hint: &Bound<'py, PyAny>, place: &str) -> PyResult<Option<Self>> {
        let hint = filled(tools, hint, &Env::new())?;
        match tools.args(&hint)?.first() {
            Some(item) => Self::of(tools, item, place),
            None => Ok(None),
        }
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
        // What holds an object, and how many members do not.
        let (mut members, mut plain, mut unknown) = (Vec::new(), 0, 0);
        for member in tools.args(&hint)? {
            let none = member.is_none() || is_none_type(&member);
            match build(tools, &member, place, env, known, depth + 1)? {
                Some(Promise::Bare) if none => {}
                Some(Promise::Bare) => plain += 1,
                Some(one) => members.push(one),
                None => unknown += 1,
            }
        }
        // `T | None` is `T`; `T | str` must still let a text through.
        return Ok(match members.len() {
            0 => (unknown == 0).then_some(Promise::Bare),
            1 if plain + unknown == 0 => members.pop(),
            _ => Some(Promise::Union(members)),
        });
    }
    if hint.is_none() || is_none_type(&hint) || origin.as_ref().is_some_and(|one| one.is(&tools.literal)) {
        return Ok(Some(Promise::Bare));
    }
    let args = match &origin {
        Some(_) => tools.args(&hint)?,
        None => Vec::new(),
    };
    let base = origin.clone().unwrap_or_else(|| hint.clone());
    let Ok(class) = base.cast::<PyType>() else { return Ok(None) };
    if holds_no_object(tools, class)? {
        return Ok(Some(Promise::Bare));
    }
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
            json::write_str(&mut key, &tools.outside(&text, Some(&hint), place)?);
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
        return Ok(Some(match members.iter().all(|one| matches!(one, Some(Promise::Bare))) {
            true => Promise::Bare,
            false => Promise::Tuple(members),
        }));
    }
    // `list[T]`, `tuple[T, ...]`, `Sequence[T]`; of a stream the items.
    Ok(match items.as_slice() {
        [item] => build(tools, item, place, env, known, depth + 1)?.map(|one| match one {
            Promise::Bare => Promise::Bare,
            one => Promise::List(Box::new(one)),
        }),
        _ => None,
    })
}

/// A type whose values are never an object with fields.
fn holds_no_object(tools: &Tools<'_>, class: &Bound<'_, PyType>) -> PyResult<bool> {
    let builtins = tools.py.import("builtins")?;
    for name in ["str", "int", "float", "bool", "bytes"] {
        if builtins.getattr(name).is_ok_and(|one| class.is(&one)) {
            return Ok(true);
        }
    }
    let known = [&tools.date, &tools.datetime, &tools.time, &tools.timedelta, &tools.uuid, &tools.decimal];
    Ok(known.iter().any(|one| class.is(*one)) || class.is_subclass(&tools.enum_class)?)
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
    } else if base.is(&builtins.getattr("set")?) || base.is(&builtins.getattr("frozenset")?) {
        named(&["set", "frozenset"])?
    } else if named(&["bool", "int", "str", "bytes"])?.iter().any(|one| one.is(&base))
        || [&tools.date, &tools.datetime, &tools.time, &tools.timedelta, &tools.uuid, &tools.decimal].iter().any(|one| base.is(*one))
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
