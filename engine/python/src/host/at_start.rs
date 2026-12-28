//! `migrate = "start"` of a database, for every way that starts the server:
//! `vector2 run`, `app.run()` and `app.serve()`. It is the first start hook.

use std::path::Path;

use pyo3::prelude::*;
use v2_config::Config;

use crate::cli::commands::at_start_runs;

/// A migration may wait for another process and build indexes.
const PATIENCE: f64 = 3600.0;

/// `(step, name, starts, timeout, call)`, as `vector2._loop` reads a hook.
pub(super) type Hook<'py> = (usize, String, bool, f64, Bound<'py, PyAny>);

pub(super) fn hooks<'py>(py: Python<'py>, config: &mut Config, folder: &Path, flavor: &str) -> PyResult<Vec<Hook<'py>>> {
    let mut hooks = Vec::new();
    for (service, entry, words) in at_start_runs(py, config)? {
        let apply = py.import("vector2._at_start")?.getattr("apply")?;
        let args = (apply, service, entry.clone(), folder.display().to_string(), words, flavor);
        let call = py.import("functools")?.getattr("partial")?.call1(args)?;
        let name = if entry.is_empty() { "db".to_owned() } else { format!("db.{entry}") };
        hooks.push((0, format!("[{name}] migrate = \"start\""), true, PATIENCE, call));
    }
    Ok(hooks)
}
