//! Python values to module cells, and module answers back to Python.
//!
//! Arguments are read once: texts and bytes are borrowed from the Python objects,
//! and only lists are copied. Lists may nest two levels deep, which covers a
//! `type` argument (a list of `[name, kind, required, nullable]`). A dataclass is the
//! list of its fields in order, and its shape is read once per class.

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};
use pyo3::{create_exception, exceptions::PyException};
use v2_abi::Cell;

use super::shape::shape_of;

create_exception!(
    vector2,
    ModuleError,
    PyException,
    "A module failed or refused the call. A refusal says why; other failures are in the log."
);

/// Where a text or bytes value is borrowed from.
#[derive(Clone, Copy)]
enum Src {
    /// An index into the Python objects kept for the call.
    Keep(usize),
    /// An index into the texts made for the call, such as a date as text.
    Owned(usize),
}

enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(Src),
    /// An index into the Python objects kept for the call.
    Bytes(usize),
}

enum Plan {
    Value(Scalar),
    List(Vec<Plan>),
}

/// The arguments of one call, read from Python and ready to become cells.
pub(crate) struct Args<'py> {
    keep: Vec<Bound<'py, PyAny>>,
    owned: Vec<String>,
    items: Vec<Plan>,
}

/// Lists may be nested: arguments are level 1, their lists level 2, and the values
/// inside a level-2 list are scalars only.
const LAST_LIST_LEVEL: usize = 2;

impl<'py> Args<'py> {
    /// Reads a tuple of arguments.
    ///
    /// # Errors
    /// A value has a type that no module can read, or lists nest too deep.
    pub(crate) fn read(args: &Bound<'py, PyTuple>) -> PyResult<Self> {
        let mut read = Self {
            keep: Vec::new(),
            owned: Vec::new(),
            items: Vec::with_capacity(args.len()),
        };
        for value in args.iter() {
            let plan = read.plan(&value, 1)?;
            read.items.push(plan);
        }
        Ok(read)
    }

    fn keep(&mut self, value: Bound<'py, PyAny>) -> Src {
        self.keep.push(value);
        Src::Keep(self.keep.len() - 1)
    }

    fn owned(&mut self, text: String) -> Src {
        self.owned.push(text);
        Src::Owned(self.owned.len() - 1)
    }

    fn plan(&mut self, value: &Bound<'py, PyAny>, level: usize) -> PyResult<Plan> {
        let py = value.py();
        if value.is_none() {
            return Ok(Plan::Value(Scalar::Null));
        }
        if value.is_instance_of::<PyBool>() {
            return Ok(Plan::Value(Scalar::Bool(value.is_truthy()?)));
        }
        if value.is_instance_of::<PyInt>() {
            return Ok(Plan::Value(match value.extract::<i64>() {
                Ok(number) => Scalar::Int(number),
                // A number that fits no cell is sent as its text, as the contract says.
                Err(_) => Scalar::Text(self.owned(value.str()?.extract::<String>()?)),
            }));
        }
        if value.is_instance_of::<PyFloat>() {
            return Ok(Plan::Value(Scalar::Float(value.extract::<f64>()?)));
        }
        if value.is_instance_of::<PyString>() {
            let src = self.keep(value.clone());
            return Ok(Plan::Value(Scalar::Text(src)));
        }
        if value.is_instance_of::<PyBytes>() {
            let at = self.keep.len();
            self.keep.push(value.clone());
            return Ok(Plan::Value(Scalar::Bytes(at)));
        }
        if value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>() {
            return self.list(value, level);
        }
        if value.is_instance_of::<PyType>() {
            return self.type_arg(value, level);
        }
        if py
            .import("dataclasses")?
            .call_method1("is_dataclass", (value,))?
            .is_truthy()?
        {
            return self.dataclass(value, level);
        }
        if is_text_type(value)? {
            let text = value.str()?.extract::<String>()?;
            let src = self.owned(text);
            return Ok(Plan::Value(Scalar::Text(src)));
        }
        Err(PyTypeError::new_err(format!(
            "a module cannot take a {}. Send None, bool, int, float, str, bytes, a list, a dataclass, \
             or a dataclass class.",
            value.get_type().name()?
        )))
    }

    fn list(&mut self, value: &Bound<'py, PyAny>, level: usize) -> PyResult<Plan> {
        if level > LAST_LIST_LEVEL {
            return Err(PyValueError::new_err(
                "a list nests too deep for a module. Send the inner list as bytes or text.",
            ));
        }
        let mut children = Vec::new();
        for item in value.try_iter()? {
            children.push(self.plan(&item?, level + 1)?);
        }
        Ok(Plan::List(children))
    }

    fn dataclass(&mut self, value: &Bound<'py, PyAny>, level: usize) -> PyResult<Plan> {
        let shape = shape_of(value.py(), &value.get_type())?;
        let mut children = Vec::with_capacity(shape.fields.len());
        for field in &shape.fields {
            children.push(self.plan(&value.getattr(field.name.as_str())?, level + 1)?);
        }
        Ok(Plan::List(children))
    }

    /// A class with fields, as `[name, type name, required]` per field.
    fn type_arg(&mut self, class: &Bound<'py, PyAny>, level: usize) -> PyResult<Plan> {
        let is_dataclass = class
            .py()
            .import("dataclasses")?
            .call_method1("is_dataclass", (class,))?;
        if !is_dataclass.is_truthy()? {
            return Err(PyTypeError::new_err(
                "a module takes a dataclass class as a type, and this class is not one",
            ));
        }
        if level >= LAST_LIST_LEVEL {
            return Err(PyValueError::new_err(
                "a type argument nests too deep for a module",
            ));
        }
        let shape = shape_of(class.py(), class)?;
        let mut entries = Vec::with_capacity(shape.fields.len());
        for field in &shape.fields {
            let name = self.owned(field.name.clone());
            let kind = self.owned(field.kind.clone());
            entries.push(Plan::List(vec![
                Plan::Value(Scalar::Text(name)),
                Plan::Value(Scalar::Text(kind)),
                Plan::Value(Scalar::Bool(field.required)),
                Plan::Value(Scalar::Bool(field.nullable)),
            ]));
        }
        Ok(Plan::List(entries))
    }

    /// Calls `use_cell` with the arguments as one LIST cell. The cell lives inside
    /// the call only, so the module must copy what it keeps.
    ///
    /// # Errors
    /// A text or a count is too long for a cell.
    pub(crate) fn with_cell<R>(&self, use_cell: impl FnOnce(&Cell<'_>) -> R) -> PyResult<R> {
        // Lists of two levels: the innermost are built first, then the outer ones.
        let mut inner: Vec<Vec<Cell<'_>>> = Vec::new();
        for item in &self.items {
            if let Plan::List(children) = item {
                for child in children {
                    if let Plan::List(grand) = child {
                        inner.push(self.scalars(grand)?);
                    }
                }
            }
        }
        let mut middle: Vec<Vec<Cell<'_>>> = Vec::new();
        let mut next = 0;
        for item in &self.items {
            if let Plan::List(children) = item {
                middle.push(self.level(children, &inner, &mut next)?);
            }
        }
        let mut next = 0;
        let top = self.level(&self.items, &middle, &mut next)?;
        let args = Cell::list(&top).map_err(|_| PyValueError::new_err("too many arguments"))?;
        Ok(use_cell(&args))
    }

    fn scalars<'a>(&'a self, plans: &'a [Plan]) -> PyResult<Vec<Cell<'a>>> {
        plans
            .iter()
            .map(|plan| match plan {
                Plan::Value(scalar) => self.scalar(scalar),
                Plan::List(_) => Err(PyValueError::new_err("a list nests too deep for a module")),
            })
            .collect()
    }

    fn level<'a>(
        &'a self,
        plans: &'a [Plan],
        arrays: &'a [Vec<Cell<'a>>],
        next: &mut usize,
    ) -> PyResult<Vec<Cell<'a>>> {
        let mut cells = Vec::with_capacity(plans.len());
        for plan in plans {
            match plan {
                Plan::Value(scalar) => cells.push(self.scalar(scalar)?),
                Plan::List(_) => {
                    let array = arrays
                        .get(*next)
                        .ok_or_else(|| PyValueError::new_err("list not built"))?;
                    *next += 1;
                    cells.push(
                        Cell::list(array).map_err(|_| PyValueError::new_err("list too long"))?,
                    );
                }
            }
        }
        Ok(cells)
    }

    fn scalar<'a>(&'a self, scalar: &Scalar) -> PyResult<Cell<'a>> {
        let too_long = || PyValueError::new_err("a value is too long for a module call");
        Ok(match *scalar {
            Scalar::Null => Cell::NULL,
            Scalar::Bool(flag) => Cell::bool(flag),
            Scalar::Int(number) => Cell::int(number),
            Scalar::Float(number) => Cell::float(number),
            Scalar::Text(src) => Cell::text(self.text(src)?).map_err(|_| too_long())?,
            Scalar::Bytes(at) => {
                let bytes = self.keep[at].cast::<PyBytes>()?.as_bytes();
                Cell::bytes(bytes).map_err(|_| too_long())?
            }
        })
    }

    fn text(&self, src: Src) -> PyResult<&str> {
        match src {
            Src::Keep(at) => Ok(self.keep[at].cast::<PyString>()?.to_str()?),
            Src::Owned(at) => Ok(self.owned[at].as_str()),
        }
    }
}

/// Dates, times, UUIDs and decimals go as their text.
fn is_text_type(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    let module = value
        .get_type()
        .getattr("__module__")?
        .extract::<String>()?;
    Ok(matches!(module.as_str(), "datetime" | "uuid" | "decimal"))
}
