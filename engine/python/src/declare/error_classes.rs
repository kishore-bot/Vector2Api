//! What a `VectorError` may carry, the error classes of the app, and the
//! `@on_error` methods that no app takes. Python only declares them.

use std::path::{Path, PathBuf};

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PySet, PyString, PyTuple, PyType};

use crate::errors::stop;

/// The engine writes these itself: they say where the answer ends, how the
/// connection goes on, and who is logged in.
const OWNED: [&str; 15] = [
    "connection", "content-encoding", "content-length", "content-type", "cookie", "date", "host", "keep-alive",
    "proxy-authenticate", "proxy-connection", "set-cookie", "te", "trailer", "transfer-encoding", "upgrade",
];

/// The statuses that belong to the codes of the engine.
const CODES: [(&str, i64); 22] = [
    ("E_BAD_REQUEST", 400), ("E_UNAUTHORIZED", 401), ("E_FORBIDDEN", 403), ("E_NOT_FOUND", 404),
    ("E_METHOD", 405), ("E_TIMEOUT", 408), ("E_CONFLICT", 409), ("E_TOO_LARGE", 413), ("E_MEDIA_TYPE", 415),
    ("E_VALIDATION", 422), ("E_IDEMPOTENCY_KEY", 422), ("E_SESSION_FULL", 422), ("E_RATE_LIMIT", 429), ("E_SESSION_CLOSED", 499),
    ("E_INTERNAL", 500), ("E_UNCERTAIN", 502), ("E_OVERLOAD", 503), ("E_UNAVAILABLE", 503),
    ("E_POOL_TIMEOUT", 503), ("E_DATABASE_DOWN", 503), ("E_ROLES_UNKNOWN", 503), ("E_DEADLINE", 504),
];

/// The most letters of the name and of the value of a header.
const NAME: usize = 64;
const VALUE: usize = 4096;

/// Deeper than any answer that is written.
const MOST_DEPTH: usize = 128;

/// Takes `headers=` and `details=` of a `VectorError`, and refuses what could
/// not be sent.
#[pyfunction]
pub(crate) fn error_extras(
    error: &Bound<'_, PyAny>,
    headers: &Bound<'_, PyAny>,
    details: &Bound<'_, PyAny>,
) -> PyResult<()> {
    let py = error.py();
    if !headers.is_none() {
        error.setattr(intern!(py, "headers"), headers)?;
    }
    if !details.is_none() {
        error.setattr(intern!(py, "details"), details)?;
    }
    // Also the ones that a class of the app sets for all its errors.
    let headers = error.getattr(intern!(py, "headers"))?;
    if !headers.is_none() {
        for pair in headers.call_method0(intern!(py, "items"))?.try_iter()? {
            let Ok((name, value)) = pair?.extract::<(String, String)>() else {
                return Err(PyTypeError::new_err("the name and the value of a header are str"));
            };
            check_header(&name, &value)?;
        }
    }
    let details = error.getattr(intern!(py, "details"))?;
    if !details.is_none() {
        let dataclass = py.import("dataclasses")?.call_method1("is_dataclass", (&details,))?;
        if details.is_instance_of::<PyType>() || !dataclass.is_truthy()? {
            return Err(PyTypeError::new_err(format!(
                "details is an object of a dataclass, not {}",
                details.get_type().name()?
            )));
        }
        refuse_rows(&details, 0)?;
    }
    Ok(())
}

/// `details` promises no fewer fields than its class has, so a row of a table would
/// send all of its columns, also those that no answer shows.
fn refuse_rows(value: &Bound<'_, PyAny>, depth: usize) -> PyResult<()> {
    let py = value.py();
    if depth > MOST_DEPTH || value.is_instance_of::<PyString>() {
        return Ok(());
    }
    if let Ok(many) = value.cast::<PyList>() {
        return many.iter().try_for_each(|one| refuse_rows(&one, depth + 1));
    }
    if let Ok(many) = value.cast::<PyTuple>() {
        return many.iter().try_for_each(|one| refuse_rows(&one, depth + 1));
    }
    if let Ok(map) = value.cast::<PyDict>() {
        return map.values().iter().try_for_each(|one| refuse_rows(&one, depth + 1));
    }
    let class = value.get_type();
    if class.hasattr(intern!(py, "__vector_model__"))? {
        return Err(PyTypeError::new_err(format!(
            "details holds a row of the table class {}, which would send all of its columns. \
             Give a dataclass with only the fields that the client may see",
            class.name()?
        )));
    }
    let Some(fields) = class.getattr_opt(intern!(py, "__dataclass_fields__"))? else { return Ok(()) };
    for name in fields.call_method0(intern!(py, "keys"))?.try_iter()? {
        if let Some(inside) = value.getattr_opt(name?.cast::<PyString>()?)? {
            refuse_rows(&inside, depth + 1)?;
        }
    }
    Ok(())
}

pub(crate) fn check_header(name: &str, value: &str) -> PyResult<()> {
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    let visible = |b: u8| b.is_ascii_graphic();
    let bytes = value.as_bytes();
    let edges = bytes.first().is_none_or(|&b| visible(b)) && bytes.last().is_none_or(|&b| visible(b));
    let fits = !name.is_empty()
        && name.len() <= NAME
        && name.bytes().all(token)
        && value.len() <= VALUE
        && edges
        && value.bytes().all(|b| visible(b) || b == b' ' || b == b'\t');
    if !fits {
        let short: String = name.chars().take(NAME).collect();
        return Err(PyValueError::new_err(format!(
            "the header {short:?} has a character that a header may not have"
        )));
    }
    let lower = name.to_ascii_lowercase();
    if OWNED.contains(&lower.as_str()) || lower.starts_with("sec-") {
        return Err(PyValueError::new_err(format!(
            "the engine sets the header {name} itself. Leave it out."
        )));
    }
    Ok(())
}

/// Refuses, at the start, an error class that would answer wrongly.
pub(crate) fn check_error_classes(py: Python<'_>) -> PyResult<()> {
    let base = py.import("vector2.errors")?.getattr("VectorError")?;
    let seen = PySet::empty(py)?;
    let mut left = vec![base];
    while let Some(found) = left.pop() {
        if seen.contains(&found)? {
            continue;
        }
        seen.add(&found)?;
        for below in found.call_method0("__subclasses__")?.try_iter()? {
            left.push(below?);
        }
        check_class(&found)?;
    }
    Ok(())
}

fn check_class(class: &Bound<'_, PyAny>) -> PyResult<()> {
    let name = || -> PyResult<String> {
        Ok(format!("{}.{}", class.getattr("__module__")?.str()?, class.getattr("__qualname__")?.str()?))
    };
    let status = class.getattr("status")?;
    let Some(status) = status.extract::<i64>().ok().filter(|status| (400..=599).contains(status)) else {
        stop!("{}: status is a number from 400 to 599, not {}", name()?, status.repr()?);
    };
    let code = class.getattr("code")?;
    let fits = |code: &str| {
        let rest = code.strip_prefix("E_").unwrap_or_default();
        (1..=62).contains(&rest.len())
            && rest.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    };
    let Some(code) = code.extract::<String>().ok().filter(|code| fits(code)) else {
        stop!("{}: code is E_ and then capitals, digits or _, not {}", name()?, code.repr()?);
    };
    if let Some((_, owned)) = CODES.iter().find(|(one, owned)| *one == code && *owned != status) {
        stop!(
            "{}: {code} is a code of the engine and goes with status {owned}, not {status}. Give the class \
             its own code.",
            name()?
        );
    }
    Ok(())
}

/// Says which `@on_error` methods in the folder of the app are not part of it.
/// `taken` are the names of those that are; `elsewhere` says that the class
/// belongs to a feature of another service.
pub(crate) fn forgotten(
    py: Python<'_>,
    folder: &Path,
    taken: &[&str],
    elsewhere: &dyn Fn(&Bound<'_, PyAny>) -> bool,
) -> PyResult<()> {
    let marked = py.import("vector2.hooks")?.getattr("_marked")?;
    let loaded = py.import("sys")?.getattr("modules")?;
    let log = py.import("logging")?.call_method1("getLogger", ("vector2",))?;
    for method in marked.call_method0("copy")?.try_iter()? {
        let method = method?;
        let name: String = method.getattr("__qualname__")?.extract()?;
        let module: String = method.getattr("__module__")?.extract()?;
        if name.contains("<locals>") || taken.contains(&name.as_str()) {
            continue;
        }
        let owner = name.split('.').next().unwrap_or_default();
        let Ok(module) = loaded.get_item(&module) else { continue };
        let file = module.getattr_opt("__file__")?.and_then(|file| file.extract::<PathBuf>().ok());
        let ours = file.is_some_and(|file| {
            file.starts_with(folder) && !file.components().any(|part| part.as_os_str() == "site-packages")
        });
        if ours && !module.getattr_opt(owner)?.is_some_and(|class| elsewhere(&class)) {
            log.call_method(
                "warning",
                (
                    "%s is marked @on_error, but %s is not part of this app: name it in App(..., provide=[%s]) \
                     or in its Feature.",
                    &name,
                    owner,
                    owner,
                ),
                None::<&Bound<'_, PyDict>>,
            )?;
        }
    }
    Ok(())
}
