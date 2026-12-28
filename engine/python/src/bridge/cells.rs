//! Python values to module cells, and module answers back to Python.
//!
//! Arguments are read once: texts and bytes are borrowed from the Python objects,
//! and only lists are copied. A dataclass is the list of its fields in order, and
//! its shape is read once per class.

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{
    PyBool, PyBytes, PyDelta, PyFloat, PyFrozenSet, PyInt, PyList, PySet, PyString, PyTuple, PyType,
};
use pyo3::{create_exception, exceptions::PyException};
use typed_arena::Arena;
use v2_abi::Cell;

use super::kinds::{delta_text, in_order};
use super::shape::shape_of;
use crate::host::Asker;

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

/// Deeper lists are refused. This also stops on a list that contains itself.
const MAX_DEPTH: usize = 64;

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
        if let Ok(asker) = value.cast::<Asker>() {
            return self.asker(asker.get());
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
        if value.is_instance_of::<PySet>() || value.is_instance_of::<PyFrozenSet>() {
            return self.list(in_order(value)?.as_any(), level);
        }
        if is_text_type(value)? {
            let text = match value.is_instance_of::<PyDelta>() {
                // `str()` of a timedelta is not a duration that is read back.
                true => delta_text(value)?,
                false => value.str()?.extract::<String>()?,
            };
            let src = self.owned(text);
            return Ok(Plan::Value(Scalar::Text(src)));
        }
        Err(PyTypeError::new_err(format!(
            "a module cannot take a {}. Send None, bool, int, float, str, bytes, a list, a dataclass, \
             or a dataclass class.",
            value.get_type().name()?
        )))
    }

    /// The asker of a request, as the module cell: `[handle, tenant, user, permissions,
    /// limited]`.
    fn asker(&mut self, asker: &Asker) -> PyResult<Plan> {
        let mut permissions = Vec::new();
        for text in asker.permissions() {
            permissions.push(Plan::Value(Scalar::Text(self.owned(text.to_owned()))));
        }
        Ok(Plan::List(vec![
            Plan::Value(Scalar::Int(asker.handle() as i64)),
            Plan::Value(Scalar::Text(self.owned(asker.tenant().to_owned()))),
            Plan::Value(Scalar::Text(self.owned(asker.user().to_owned()))),
            Plan::List(permissions),
            Plan::Value(Scalar::Bool(asker.limited())),
        ]))
    }

    fn list(&mut self, value: &Bound<'py, PyAny>, level: usize) -> PyResult<Plan> {
        too_deep(level)?;
        let mut children = Vec::new();
        for item in value.try_iter()? {
            children.push(self.plan(&item?, level + 1)?);
        }
        Ok(Plan::List(children))
    }

    fn dataclass(&mut self, value: &Bound<'py, PyAny>, level: usize) -> PyResult<Plan> {
        too_deep(level)?;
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
        too_deep(level)?;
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
        let arena = Arena::new();
        let args = self.list_cell(&self.items, &arena)?;
        Ok(use_cell(&args))
    }

    /// The arena keeps the lists alive while the cells point to them.
    fn list_cell<'a>(
        &'a self,
        plans: &'a [Plan],
        arena: &'a Arena<Vec<Cell<'a>>>,
    ) -> PyResult<Cell<'a>> {
        let mut cells = Vec::with_capacity(plans.len());
        for plan in plans {
            cells.push(match plan {
                Plan::Value(scalar) => self.scalar(scalar)?,
                Plan::List(items) => self.list_cell(items, arena)?,
            });
        }
        let cells: &'a Vec<Cell<'a>> = arena.alloc(cells);
        Cell::list(cells).map_err(|_| PyValueError::new_err("a list is too long for a module"))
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

fn too_deep(level: usize) -> PyResult<()> {
    match level > MAX_DEPTH {
        true => Err(PyValueError::new_err(format!(
            "a value nests deeper than {MAX_DEPTH} levels, which no module takes"
        ))),
        false => Ok(()),
    }
}

/// Dates, times, durations, UUIDs and decimals go as their text.
fn is_text_type(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    let module = value
        .get_type()
        .getattr("__module__")?
        .extract::<String>()?;
    Ok(matches!(module.as_str(), "datetime" | "uuid" | "decimal"))
}
