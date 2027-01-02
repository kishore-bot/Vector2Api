//! The functions and classes of Python that reading type hints needs, looked
//! up once for an application.

use std::cell::RefCell;
use std::sync::Arc;

use pyo3::exceptions::PyNameError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple, PyType};

use super::cookie_session::CookieShape;
use super::naming::Names;
use crate::errors::stop;

pub(crate) struct Tools<'py> {
    pub py: Python<'py>,
    get_type_hints: Bound<'py, PyAny>,
    get_origin: Bound<'py, PyAny>,
    get_args: Bound<'py, PyAny>,
    signature: Bound<'py, PyAny>,
    pub getattr_static: Bound<'py, PyAny>,
    is_function: Bound<'py, PyAny>,
    is_method: Bound<'py, PyAny>,
    is_coroutine: Bound<'py, PyAny>,
    is_generator: Bound<'py, PyAny>,
    is_async_generator: Bound<'py, PyAny>,
    empty: Bound<'py, PyAny>,
    protocol_members: Bound<'py, PyAny>,
    pub is_typeddict: Bound<'py, PyAny>,
    pub annotated: Bound<'py, PyAny>,
    alias: Bound<'py, PyAny>,
    pub union: Bound<'py, PyAny>,
    /// The kind of `X | None` on Python 3.13; since 3.14 it is `union`.
    written_union: Bound<'py, PyAny>,
    pub literal: Bound<'py, PyAny>,
    pub any: Bound<'py, PyAny>,
    pub class_var: Bound<'py, PyAny>,
    pub enum_class: Bound<'py, PyAny>,
    /// `date`, `datetime`, `time`, `timedelta`, `UUID` and `Decimal`.
    pub time: Bound<'py, PyAny>,
    pub timedelta: Bound<'py, PyAny>,
    pub date: Bound<'py, PyAny>,
    pub datetime: Bound<'py, PyAny>,
    pub uuid: Bound<'py, PyAny>,
    pub decimal: Bound<'py, PyAny>,
    pub dataclasses: Bound<'py, PyModule>,
    pub missing: Bound<'py, PyAny>,
    /// `collections.abc`
    pub abc: Bound<'py, PyModule>,
    /// `vector2.fields`: the rules inside `Annotated`.
    pub fields: Bound<'py, PyModule>,
    /// `vector2.declare`
    pub declare: Bound<'py, PyModule>,
    /// How the handler that is read now names its JSON.
    pub names: Names,
    /// The classes of `CookieSession` that were read.
    pub(super) cookies: RefCell<Vec<Arc<CookieShape>>>,
}

pub(crate) struct Parameter<'py> {
    pub name: String,
    /// As in `inspect.Parameter`.
    pub kind: i32,
    pub default: Option<Bound<'py, PyAny>>,
}

impl Parameter<'_> {
    pub const PLAIN: i32 = 1;

    /// `*args` or `**kwargs`.
    pub fn collects(&self) -> bool {
        matches!(self.kind, 2 | 4)
    }
}

impl<'py> Tools<'py> {
    pub fn new(py: Python<'py>) -> PyResult<Self> {
        let typing = py.import("typing")?;
        let inspect = py.import("inspect")?;
        let datetime = py.import("datetime")?;
        let dataclasses = py.import("dataclasses")?;
        Ok(Self {
            py,
            names: Names::default(),
            cookies: RefCell::default(),
            get_type_hints: typing.getattr("get_type_hints")?,
            get_origin: typing.getattr("get_origin")?,
            get_args: typing.getattr("get_args")?,
            signature: inspect.getattr("signature")?,
            getattr_static: inspect.getattr("getattr_static")?,
            is_function: inspect.getattr("isfunction")?,
            is_method: inspect.getattr("ismethod")?,
            is_coroutine: inspect.getattr("iscoroutinefunction")?,
            is_generator: inspect.getattr("isgeneratorfunction")?,
            is_async_generator: inspect.getattr("isasyncgenfunction")?,
            empty: inspect.getattr("Parameter")?.getattr("empty")?,
            protocol_members: typing.getattr("get_protocol_members")?,
            is_typeddict: typing.getattr("is_typeddict")?,
            annotated: typing.getattr("Annotated")?,
            alias: typing.getattr("TypeAliasType")?,
            union: typing.getattr("Union")?,
            written_union: py.import("types")?.getattr("UnionType")?,
            literal: typing.getattr("Literal")?,
            any: typing.getattr("Any")?,
            class_var: typing.getattr("ClassVar")?,
            enum_class: py.import("enum")?.getattr("Enum")?,
            time: datetime.getattr("time")?,
            timedelta: datetime.getattr("timedelta")?,
            date: datetime.getattr("date")?,
            datetime: datetime.getattr("datetime")?,
            uuid: py.import("uuid")?.getattr("UUID")?,
            decimal: py.import("decimal")?.getattr("Decimal")?,
            missing: dataclasses.getattr("MISSING")?,
            dataclasses,
            abc: py.import("collections.abc")?,
            fields: py.import("vector2.fields")?,
            declare: py.import("vector2.declare")?,
        })
    }

    /// The type hints of a class or function, by name.
    pub fn hints(&self, target: &Bound<'py, PyAny>, place: &str) -> PyResult<Bound<'py, PyDict>> {
        let options = PyDict::new(self.py);
        options.set_item("include_extras", true)?;
        match self.get_type_hints.call((target,), Some(&options)) {
            Ok(found) => Ok(found.cast_into()?),
            Err(error) if error.is_instance_of::<PyNameError>(self.py) => {
                stop!("{place}: {}", error.value(self.py))
            }
            Err(error) => Err(error),
        }
    }

    /// `union` for every union, however it is written.
    pub fn origin(&self, hint: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let origin = self.get_origin.call1((hint,))?;
        if origin.is(&self.written_union) {
            return Ok(Some(self.union.clone()));
        }
        Ok((!origin.is_none()).then_some(origin))
    }

    pub fn is_origin(
        &self,
        hint: &Bound<'py, PyAny>,
        wanted: &Bound<'py, PyAny>,
    ) -> PyResult<bool> {
        Ok(self.origin(hint)?.is_some_and(|origin| origin.is(wanted)))
    }

    pub fn args(&self, hint: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let args = self.get_args.call1((hint,))?;
        Ok(args.cast::<PyTuple>()?.iter().collect())
    }

    /// `X` of `type A = X`.
    pub fn aliased(&self, hint: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
        if hint.is_instance(&self.alias)? {
            return hint.getattr("__value__").map(Some);
        }
        Ok(None)
    }

    /// The type itself behind any `type A = ...`.
    pub fn opened(&self, hint: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let mut hint = hint.clone();
        while let Some(meant) = self.aliased(&hint)? {
            hint = meant;
        }
        Ok(hint)
    }

    /// The type of `Inject[X]`.
    pub fn injected(&self, hint: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let hint = &self.opened(hint)?;
        if self.is_origin(hint, &self.declare.getattr("Inject")?)? {
            return Ok(self.args(hint)?.into_iter().next());
        }
        Ok(None)
    }

    pub fn is_list(&self, hint: &Bound<'py, PyAny>) -> PyResult<bool> {
        let list = self.py.get_type::<PyList>();
        if self.is_origin(hint, &self.annotated)? {
            return self.is_origin(&self.args(hint)?[0], &list);
        }
        self.is_origin(hint, &list)
    }

    /// The parameters of a function, or of the constructor of a class.
    pub fn parameters(&self, target: &Bound<'py, PyAny>) -> PyResult<Vec<Parameter<'py>>> {
        let found = self.signature.call1((target,))?.getattr("parameters")?;
        let read = |one: PyResult<Bound<'py, PyAny>>| {
            let one = one?;
            let default = one.getattr("default")?;
            Ok(Parameter {
                name: one.getattr("name")?.extract()?,
                kind: one.getattr("kind")?.extract()?,
                default: (!default.is(&self.empty)).then_some(default),
            })
        };
        found
            .call_method0("values")?
            .try_iter()?
            .map(read)
            .collect()
    }

    /// Refuses a class that cannot be made without arguments.
    pub fn takes_nothing(&self, class: &Bound<'py, PyAny>) -> PyResult<()> {
        self.signature
            .call1((class,))?
            .call_method0("bind")
            .map(drop)
    }

    pub fn is_function(&self, value: &Bound<'py, PyAny>) -> PyResult<bool> {
        self.is_function.call1((value,))?.is_truthy()
    }

    pub fn is_callable_source(&self, value: &Bound<'py, PyAny>) -> PyResult<bool> {
        Ok(self.is_function(value)? || self.is_method.call1((value,))?.is_truthy()?)
    }

    pub fn is_coroutine(&self, function: &Bound<'py, PyAny>) -> PyResult<bool> {
        self.is_coroutine.call1((function,))?.is_truthy()
    }

    pub fn is_generator(&self, function: &Bound<'py, PyAny>) -> PyResult<bool> {
        self.is_generator.call1((function,))?.is_truthy()
    }

    pub fn is_async_generator(&self, function: &Bound<'py, PyAny>) -> PyResult<bool> {
        self.is_async_generator.call1((function,))?.is_truthy()
    }

    pub fn is_dataclass(&self, class: &Bound<'py, PyAny>) -> PyResult<bool> {
        class.hasattr("__dataclass_fields__")
    }

    pub fn is_protocol(&self, class: &Bound<'py, PyAny>) -> bool {
        let marked = class.getattr("_is_protocol");
        marked.is_ok_and(|marked| marked.is_truthy().unwrap_or(false))
    }

    pub fn members_of(&self, protocol: &Bound<'py, PyAny>) -> PyResult<Vec<String>> {
        let names = self.protocol_members.call1((protocol,))?;
        let mut names: Vec<String> = names
            .try_iter()?
            .map(|name| name?.extract())
            .collect::<PyResult<_>>()?;
        // The mark of a contract that this one extends is no member.
        names.retain(|name| !name.starts_with("__vector_"));
        names.sort_unstable();
        Ok(names)
    }

    pub fn is_subclass(&self, hint: &Bound<'py, PyAny>, of: &Bound<'py, PyAny>) -> PyResult<bool> {
        match hint.cast::<PyType>() {
            Ok(class) => class.is_subclass(of),
            Err(_) => Ok(false),
        }
    }
}

/// The name of a class, or the text of any other type hint.
///
/// Not `to_string()`, here and where a decorator runs: it calls `str()`, which takes a
/// waiting Ctrl+C, prints it as "Exception ignored in" and loses it.
pub(crate) fn type_name(value: &Bound<'_, PyAny>) -> String {
    let name = match value.cast::<PyType>() {
        Ok(class) => class.name(),
        Err(_) => value.str(),
    };
    name.map_or_else(|_| "?".into(), |name| name.to_string_lossy().into_owned())
}

/// A value from the own dictionary of a class, not from what it extends.
pub(crate) fn own<'py>(
    class: &Bound<'py, PyAny>,
    name: &str,
) -> PyResult<Option<Bound<'py, PyAny>>> {
    // What is no class, such as a number given by mistake, has none.
    let Some(namespace) = class.getattr_opt("__dict__")? else { return Ok(None) };
    let found = namespace.call_method1("get", (name,))?;
    Ok((!found.is_none()).then_some(found))
}

pub(crate) fn module_of(value: &Bound<'_, PyAny>) -> String {
    let name = value.getattr("__module__").and_then(|name| name.extract());
    name.unwrap_or_default()
}
