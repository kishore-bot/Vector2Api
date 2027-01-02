//! The shape of a dataclass, decided once per class: its fields in order, the
//! kind of each field, whether it may be null, and whether it has a default.
//! Shapes are cached for the life of the program; classes live as long.

use std::sync::{Arc, Mutex, PoisonError};

use pyo3::prelude::*;
use pyo3::sync::MutexExt;
use pyo3::types::PyString;

/// One field of a dataclass.
pub(crate) struct Field {
    pub name: String,
    /// The annotation as written. It may be a type variable of a generic class.
    pub ty: Py<PyAny>,
    /// The kind a module reads: bool, int, float, str, date, datetime, timeofday, duration, uuid,
    /// decimal, choice (an enum), list, any, or the name of another class.
    pub kind: String,
    pub nullable: bool,
    /// Without a default, a field must be given.
    pub required: bool,
}

pub(crate) struct Shape {
    pub fields: Vec<Field>,
}

// Classes live as long as the program; their shapes are kept with them.
static SHAPES: Mutex<Vec<(Py<PyAny>, Arc<Shape>)>> = Mutex::new(Vec::new());

/// The shape of a dataclass class. Read once; later calls only compare the class.
///
/// # Errors
/// The class is not a dataclass, or a field cannot be read.
pub(crate) fn shape_of(py: Python<'_>, class: &Bound<'_, PyAny>) -> PyResult<Arc<Shape>> {
    if let Some(shape) = known_shape(py, class) {
        return Ok(shape);
    }
    // Not under the lock: Python runs below, and it may call back into here.
    let dataclasses = py.import("dataclasses")?;
    let missing = dataclasses.getattr("MISSING")?;
    let mut fields = Vec::new();
    for field in dataclasses.call_method1("fields", (class,))?.try_iter()? {
        let field = field?;
        let name: Bound<'_, PyString> = field.getattr("name")?.cast_into()?;
        let ty = field.getattr("type")?;
        let (kind, nullable, inner) = kind_of(py, &ty)?;
        let required = field.getattr("default")?.is(&missing) && field.getattr("default_factory")?.is(&missing);
        fields.push(Field {
            name: name.to_str()?.to_owned(),
            ty: ty.unbind(),
            kind,
            nullable,
            required,
        });
        drop(inner);
    }
    // Another thread may have read it in the meantime: its shape stays.
    if let Some(shape) = known_shape(py, class) {
        return Ok(shape);
    }
    let shape = Arc::new(Shape { fields });
    let entry = (class.clone().unbind(), shape.clone());
    SHAPES.lock_py_attached(py).unwrap_or_else(PoisonError::into_inner).push(entry);
    Ok(shape)
}

fn known_shape(py: Python<'_>, class: &Bound<'_, PyAny>) -> Option<Arc<Shape>> {
    let known = SHAPES.lock_py_attached(py).unwrap_or_else(PoisonError::into_inner);
    let found = known.iter().find(|(seen, _)| seen.as_ptr() == class.as_ptr());
    found.map(|(_, shape)| shape.clone())
}

/// The kind of an annotation: `(kind, nullable, the type without None)`. A
/// `X | None` or `Optional[X]` is `X` and nullable.
///
/// # Errors
/// The annotation cannot be read.
pub(crate) fn kind_of<'py>(py: Python<'py>, ty: &Bound<'py, PyAny>) -> PyResult<(String, bool, Bound<'py, PyAny>)> {
    let typing = py.import("typing")?;
    let types = py.import("types")?;
    let none_type = py.None().into_bound(py).get_type().into_any();
    let mut nullable = false;
    let mut inner = ty.clone();
    let origin = typing.call_method1("get_origin", (ty,))?;
    let union = typing.getattr("Union")?;
    let union_type = types.getattr("UnionType")?;
    if !origin.is_none() && (origin.is(&union) || origin.is(&union_type)) {
        for arg in typing.call_method1("get_args", (ty,))?.try_iter()? {
            let arg = arg?;
            if arg.is_none() || arg.is(&none_type) {
                nullable = true;
            } else {
                inner = arg;
            }
        }
    }
    let builtins = py.import("builtins")?;
    for (name, kind) in [("bool", "bool"), ("int", "int"), ("float", "float"), ("str", "str")] {
        if inner.is(&builtins.getattr(name)?) {
            return Ok((kind.into(), nullable, inner));
        }
    }
    if inner.is_instance(&typing.getattr("TypeVar")?)? {
        return Ok(("any".into(), nullable, inner));
    }
    if !origin.is_none() && origin.is(&builtins.getattr("list")?) {
        return Ok(("list".into(), nullable, inner));
    }
    if inner.is_instance_of::<pyo3::types::PyType>() {
        let module = inner.getattr("__module__")?.extract::<String>()?;
        let name = inner.getattr("__name__")?.extract::<String>()?;
        let kind = match (module.as_str(), name.as_str()) {
            ("datetime", "datetime") => "datetime".to_owned(),
            ("datetime", "date") => "date".to_owned(),
            ("datetime", "time") => "timeofday".to_owned(),
            ("datetime", "timedelta") => "duration".to_owned(),
            ("uuid", "UUID") => "uuid".to_owned(),
            ("decimal", "Decimal") => "decimal".to_owned(),
            _ => {
                let enum_base = py.import("enum")?.getattr("Enum")?;
                if inner.cast::<pyo3::types::PyType>()?.is_subclass(&enum_base)? {
                    "choice".to_owned()
                } else {
                    name
                }
            }
        };
        return Ok((kind, nullable, inner));
    }
    Ok(("any".into(), nullable, inner))
}
