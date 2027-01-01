//! What `CookieSession[T]` is in the app: the cookie of one class for one
//! request. It is opened at the first look and sealed at each `save`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use http::HeaderValue;
use pyo3::exceptions::{PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyType;
use v2_runtime::Jar;
use v2_schema::parse_json;
use v2_security::seal;

use super::encode::Encoder;
use crate::declare::{CookieKeys, CookieShape};

/// `SessionFull`: the client filled the session, such as a cart that grows, so the
/// answer is 422 and not 500. The sizes are for the developer, as a note.
fn full(py: Python<'_>, name: &str, bytes: usize, most: usize) -> PyResult<PyErr> {
    let made = py.import("vector2.errors")?.getattr("SessionFull")?.call1(("the session is full",))?;
    made.call_method1(
        "add_note",
        (format!(
            "CookieSession: the cookie {name} would have {bytes} bytes, and may have {most}. Keep less in it, \
             such as ids, and the rest in the database."
        ),),
    )?;
    Ok(PyErr::from_value(made))
}

#[pyclass(frozen, module = "vector2", name = "CookieSession")]
pub(crate) struct CookieSession {
    shape: Arc<CookieShape>,
    encoder: Arc<Encoder>,
    jar: Arc<Jar>,
    /// The place of the cookie in the jar.
    at: usize,
    /// The method may change things.
    writable: bool,
    /// None: not looked at yet.
    value: Mutex<Option<Option<Py<PyAny>>>>,
}

fn now() -> u64 {
    v2_loader::test_now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

impl CookieSession {
    pub(crate) fn new(
        shape: Arc<CookieShape>,
        encoder: Arc<Encoder>,
        jar: Arc<Jar>,
        at: usize,
        writable: bool,
    ) -> Self {
        Self { shape, encoder, jar, at, writable, value: Mutex::default() }
    }

    fn keys(&self) -> PyResult<&CookieKeys> {
        let keys = self.shape.keys.get();
        keys.map(Arc::as_ref).ok_or_else(|| PyRuntimeError::new_err("[session] was not read"))
    }

    /// The object of what the browser sent. Every fault is None: a forged, old or
    /// foreign cookie, and a class that has changed.
    fn open(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let keys = self.keys()?;
        let Some(sent) = self.jar.sent(self.at) else { return Ok(None) };
        let mut secrets = vec![keys.settings.key.as_bytes()];
        secrets.extend(keys.settings.previous_key.as_deref().map(str::as_bytes));
        let age = u64::from(keys.settings.age);
        let found = seal::open(&secrets, &self.shape.name, sent, now(), age);
        let Some(data) = found.and_then(|json| parse_json(&self.shape.ty, &json).ok()) else {
            return Ok(None);
        };
        let made = match self.shape.builder.has_checks() {
            true => self.shape.builder.checked_data(py, &data),
            false => self.shape.builder.data(py, &data),
        };
        match made {
            Ok(value) => Ok(Some(value.unbind())),
            // What `__post_init__` or the class refuses today.
            Err(error) if error.is_instance_of::<pyo3::exceptions::PyException>(py) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn writing(&self) -> PyResult<()> {
        if self.writable {
            return Ok(());
        }
        Err(PyRuntimeError::new_err(
            "a GET or a @query only reads the CookieSession: it must not change anything, and another website \
             can make a browser send it. Save or clear in a @command.",
        ))
    }

    fn put(&self, line: String, value: Option<Py<PyAny>>) -> PyResult<()> {
        let line = HeaderValue::from_str(&line).map_err(|_| PyValueError::new_err("the cookie cannot be sent"))?;
        if !self.jar.put(self.at, line) {
            return Err(PyRuntimeError::new_err("the request has ended, so its cookie cannot change any more"));
        }
        *self.value.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
        Ok(())
    }

    fn line(&self, value: &str, age: u32) -> PyResult<String> {
        let site = if self.keys()?.settings.strict { "Strict" } else { "Lax" };
        let name = &self.shape.name;
        Ok(format!("{name}={value}; Path=/; Max-Age={age}; Secure; HttpOnly; SameSite={site}"))
    }
}

#[pymethods]
impl CookieSession {
    #[classmethod]
    fn __class_getitem__<'py>(cls: &Bound<'py, PyType>, item: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let types = cls.py().import("types")?;
        types.getattr("GenericAlias")?.call1((cls, item))
    }

    /// What the browser keeps, or what was saved just now. None without one.
    #[getter]
    fn data(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        let known = |value: &Option<Py<PyAny>>| value.as_ref().map(|one| one.clone_ref(py));
        if let Some(value) = &*self.value.lock().unwrap_or_else(PoisonError::into_inner) {
            return Ok(known(value));
        }
        // Not locked while Python runs.
        let opened = self.open(py)?;
        let mut value = self.value.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(known(value.get_or_insert(opened)))
    }

    /// Keeps `value` in the browser, once the command has succeeded.
    fn save(&self, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = value.py();
        self.writing()?;
        let class = self.shape.class.bind(py);
        if !value.get_type().is(class) {
            return Err(PyTypeError::new_err(format!(
                "this CookieSession saves a {}, not a {}",
                class.cast::<PyType>()?.name()?,
                value.get_type().name()?
            )));
        }
        let json = match &self.shape.promise {
            Some(promise) => self.encoder.encode_promised(value, promise),
            None => self.encoder.encode(value),
        }?;
        // Read back at once: what breaks a rule would be lost silently.
        if let Err(problems) = parse_json(&self.shape.ty, &json) {
            let found: Vec<String> = problems.iter().map(|one| format!("{} {}", one.field, one.message)).collect();
            return Err(PyValueError::new_err(format!("CookieSession: {}", found.join("; "))));
        }
        let keys = self.keys()?;
        let age = keys.settings.age;
        let (now, name) = (now(), &self.shape.name);
        let sealed = seal::seal(keys.settings.key.as_bytes(), name, now, now + u64::from(age), &json)
            .ok_or_else(|| PyRuntimeError::new_err("the system gives no random bytes"))?;
        let line = self.line(&sealed, age)?;
        if line.len() > keys.most {
            return Err(full(py, name, line.len(), keys.most)?);
        }
        self.put(line, Some(value.clone().unbind()))
    }

    /// Removes the cookie from the browser, once the command has succeeded.
    fn clear(&self) -> PyResult<()> {
        self.writing()?;
        self.put(self.line("", 0)?, None)
    }

    // Never the values: they are of one user.
    fn __repr__(&self) -> String {
        format!("CookieSession({})", self.shape.name)
    }
}
