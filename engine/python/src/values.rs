//! Values that the engine makes and the application reads.

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_config::redact::REDACTED;
use v2_security::valid_permission;

const MAX_PERMISSIONS: usize = 64;

/// The verified caller. A handler receives it by asking for this type.
#[pyclass(frozen, eq, hash, module = "vector2")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Caller {
    #[pyo3(get)]
    pub tenant: String,
    #[pyo3(get)]
    pub user_id: String,
    pub permissions: Vec<String>,
}

#[pymethods]
impl Caller {
    #[new]
    #[pyo3(signature = (tenant, user_id = String::new(), permissions = Vec::new()))]
    fn new(tenant: String, user_id: String, permissions: Vec<String>) -> PyResult<Self> {
        if tenant.trim().is_empty() {
            return Err(PyValueError::new_err("Caller needs a tenant"));
        }
        if permissions.len() > MAX_PERMISSIONS
            || !permissions.iter().all(|name| valid_permission(name))
        {
            return Err(PyValueError::new_err(
                "Caller needs a tuple of up to 64 valid permission names",
            ));
        }
        Ok(Self {
            tenant,
            user_id,
            permissions,
        })
    }

    #[getter]
    fn permissions<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyTuple>> {
        pyo3::types::PyTuple::new(py, &self.permissions)
    }

    /// Whether the caller has this permission.
    fn can(&self, permission: &str) -> bool {
        self.permissions.iter().any(|name| name == permission)
    }

    fn __repr__(&self) -> String {
        format!(
            "Caller(tenant={:?}, user_id={:?})",
            self.tenant, self.user_id
        )
    }
}

/// The address the request came from: `client: ClientAddress`. `ip` is None
/// without a network.
#[pyclass(frozen, eq, hash, module = "vector2")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct ClientAddress {
    #[pyo3(get)]
    pub ip: Option<String>,
}

#[pymethods]
impl ClientAddress {
    #[new]
    #[pyo3(signature = (ip = None))]
    fn new(ip: Option<String>) -> Self {
        Self { ip }
    }

    fn __repr__(&self) -> String {
        format!(
            "ClientAddress(ip={:?})",
            self.ip.as_deref().unwrap_or("None")
        )
    }
}

/// What a client of server-sent events sends when it connects again:
/// `last: LastEventId`. `value` is None for a new one.
#[pyclass(frozen, eq, hash, module = "vector2")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct LastEventId {
    #[pyo3(get)]
    pub value: Option<String>,
}

#[pymethods]
impl LastEventId {
    #[new]
    #[pyo3(signature = (value = None))]
    fn new(value: Option<String>) -> Self {
        Self { value }
    }
}

/// A text that does not show itself. Only `reveal()` gives it.
///
/// In a class with `@settings` it comes from `secrets.toml`. In a request body
/// it suits a password: it appears in no log and in no answer.
#[pyclass(frozen, module = "vector2")]
pub(crate) struct Secret(String);

#[pymethods]
impl Secret {
    #[new]
    pub(crate) fn new(value: String) -> Self {
        Self(value)
    }

    fn reveal(&self) -> &str {
        &self.0
    }

    fn __repr__(&self) -> &'static str {
        REDACTED
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        // Takes the same time wherever the difference is.
        other.cast::<Self>().is_ok_and(|other| {
            let (one, two) = (self.0.as_bytes(), other.get().0.as_bytes());
            let differ = one.iter().zip(two).fold(0, |all, (a, b)| all | (a ^ b));
            one.len() == two.len() && std::hint::black_box(differ) == 0
        })
    }

    #[classattr]
    const __hash__: Option<Py<PyAny>> = None;

    fn __copy__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __deepcopy__(slf: Py<Self>, _memo: &Bound<'_, PyAny>) -> Py<Self> {
        slf
    }

    fn __reduce__(&self) -> PyResult<()> {
        Err(PyTypeError::new_err(
            "a Secret cannot be written to a file or sent to another process",
        ))
    }
}

/// `text` without the values of `secrets.toml`, for logs.
#[pyfunction]
pub(crate) fn redact(text: &str) -> String {
    v2_config::redact::redact(text).into_owned()
}

pub(crate) fn is_class<T: pyo3::PyTypeInfo>(hint: &Bound<'_, PyAny>) -> bool {
    hint.cast::<PyType>()
        .is_ok_and(|ty| ty.is(hint.py().get_type::<T>()))
}
