//! Where a class or a method is written, for `vector2 check`.

use std::path::{Path, PathBuf};

use pyo3::prelude::*;
use pyo3::types::PyBytes;

use super::borders::shown;

/// The file, line and column of the `def` or `class` statement. Python only
/// knows the line of the first decorator, so the file is parsed. None when it
/// cannot be told.
pub(crate) fn place_of(object: &Bound<'_, PyAny>, folder: &Path) -> Option<(String, u32, u32)> {
    let py = object.py();
    // `@on(...)` and other decorators stand around what the developer wrote.
    let inner = object.getattr_opt("__wrapped__").ok().flatten();
    let inner = inner.and_then(|_| py.import("inspect").ok()?.call_method1("unwrap", (object,)).ok());
    let object = inner.as_ref().unwrap_or(object);
    let found = || -> PyResult<Option<(String, u32, u32)>> {
        let file: PathBuf = py
            .import("inspect")?
            .call_method1("getfile", (object,))?
            .extract()?;
        let first: u32 = match object.getattr_opt("__code__")? {
            Some(code) => code.getattr("co_firstlineno")?.extract()?,
            None => object.getattr("__firstlineno__")?.extract()?,
        };
        let name: String = object.getattr("__name__")?.extract()?;
        let bytes = std::fs::read(&file)?;
        let ast = py.import("ast")?;
        let tree = ast.call_method1("parse", (PyBytes::new(py, &bytes),))?;
        for node in ast.call_method1("walk", (tree,))?.try_iter()? {
            let node = node?;
            let Some(written) = node.getattr_opt("decorator_list")? else {
                continue;
            };
            if node.getattr("name")?.extract::<String>()? != name {
                continue;
            }
            let line: u32 = node.getattr("lineno")?.extract()?;
            let mut start = line;
            for decorator in written.try_iter()? {
                start = start.min(decorator?.getattr("lineno")?.extract()?);
            }
            if start == first || line == first {
                // Only spaces stand before it, so bytes and characters agree.
                let column: u32 = node.getattr("col_offset")?.extract()?;
                return Ok(Some((shown(&file, folder), line, column + 1)));
            }
        }
        Ok(None)
    };
    found().ok().flatten()
}
