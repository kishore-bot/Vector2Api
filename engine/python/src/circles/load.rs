//! The import circle that breaks the import itself. Python stops before the app
//! exists, so the path is read from the frames of the error.

use std::path::Path;

use pyo3::exceptions::{PyAttributeError, PyImportError};
use pyo3::prelude::*;
use v2_circles::{Graph, Kind, Sure};
use v2_studio_format::Problem;

use super::problem;
use crate::declare::shown;

/// One file of the app in the traceback: its module, file and line.
struct Frame {
    module: String,
    file: String,
    line: u32,
}

/// None: the error is no circle of imports, or its path is not in the frames.
pub(crate) fn import_circle(py: Python<'_>, error: &PyErr, root: &Path) -> Option<Problem> {
    if !error.is_instance_of::<PyImportError>(py) && !error.is_instance_of::<PyAttributeError>(py) {
        return None;
    }
    let text = error.value(py).to_string();
    if !text.contains("circular import") {
        return None;
    }
    // `... partially initialized module 'a.b' ...`
    let (_, rest) = text.split_once("partially initialized module '")?;
    let (again, _) = rest.split_once('\'')?;
    let frames = frames(py, error, root);
    let first = frames.iter().position(|frame| frame.module == again)?;
    let mut graph = Graph::default();
    for (number, frame) in frames.iter().enumerate().skip(first) {
        let next = frames.get(number + 1).map_or(again, |next| &next.module);
        let (from, to) = (graph.node(&frame.module), graph.node(next));
        let what = format!("{} imports {next}", frame.module);
        graph.edge_at(from, to, Sure::Always, what, Some((frame.file.clone(), frame.line)));
    }
    let found = graph.found(Kind::Imports);
    let mut one = problem(found.first()?, v2_studio_format::Level::Error);
    one.text = format!("{}. Python said: {text}", one.text);
    Some(one)
}

fn frames(py: Python<'_>, error: &PyErr, root: &Path) -> Vec<Frame> {
    let mut walk = error.traceback(py).map(|trace| trace.into_any());
    let mut found = Vec::new();
    while let Some(current) = walk {
        let frame = || -> PyResult<Option<Frame>> {
            let frame = current.getattr("tb_frame")?;
            let file: std::path::PathBuf = frame.getattr("f_code")?.getattr("co_filename")?.extract()?;
            let installed = file.components().any(|part| part.as_os_str() == "site-packages");
            if !file.starts_with(root) || installed {
                return Ok(None);
            }
            Ok(Some(Frame {
                module: frame.getattr("f_globals")?.get_item("__name__")?.extract()?,
                file: shown(&file, root),
                line: current.getattr("tb_lineno")?.extract()?,
            }))
        };
        found.extend(frame().ok().flatten());
        walk = current.getattr("tb_next").ok().filter(|next| !next.is_none());
    }
    found
}
