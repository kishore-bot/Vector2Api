//! Puts the mark of a decorator on what it marks.

use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::PyString;

use crate::errors::StartupError;

/// `setattr(target, name, mark)`. A text as the target is a path given as the
/// first word, `@command("/cart/{item}")`: said here, with the file and line.
#[pyfunction]
pub(crate) fn put_mark<'py>(target: Bound<'py, PyAny>, name: &str, mark: Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let py = target.py();
    let route = name == "__vector_operation__";
    // `@raw("/echo")`: the path stands where the method belongs.
    let method = route.then(|| mark.getattr("method").and_then(|one| one.extract::<String>()).ok()).flatten();
    let path = match target.cast::<PyString>() {
        Ok(path) if route || name == "__vector_unit__" => Some(path.repr()?.to_string_lossy().into_owned()),
        _ => None,
    };
    let raw = method.filter(|one| one.starts_with('/'));
    if path.is_some() || raw.is_some() {
        // The first frame is in `vector2.declare`; the app is the first one that is not.
        let mut frame = py.import("sys")?.call_method1("_getframe", (0,))?;
        let inside: String = frame.getattr("f_code")?.getattr("co_filename")?.extract()?;
        let mut word = String::new();
        loop {
            let code = frame.getattr(intern!(py, "f_code"))?;
            let file: String = code.getattr("co_filename")?.extract()?;
            if file != inside {
                let line: u32 = frame.getattr("f_lineno")?.extract()?;
                return Err(StartupError::new_err(match (&path, &raw) {
                    (Some(path), _) => format!(
                        "{file}:{line}: @{word} takes no path as its first word. Write @{word}(path={path})."
                    ),
                    (None, raw) => {
                        let path = raw.as_deref().unwrap_or_default();
                        format!("{file}:{line}: the first word of @raw is the method. Write @raw(\"POST\", \"{path}\").")
                    }
                }));
            }
            word = code.getattr("co_name")?.extract()?;
            frame = frame.getattr("f_back")?;
        }
    }
    target.setattr(name, mark)?;
    Ok(target)
}
