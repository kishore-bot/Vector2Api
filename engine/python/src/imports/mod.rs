//! `[imports] lazy` of `vector.toml`: libraries that are loaded at their first use, on
//! every Python. The files of the app that name one are read before they run, and those
//! imports are set aside (`rewrite`). Python 3.15 can do that itself; before it the names
//! wait in the builtins of the file (`waiting`).

mod finder;
mod listed;
pub(crate) mod report;
mod rewrite;
mod waiting;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use pyo3::prelude::*;
use v2_config::Config;

pub(crate) use listed::check;
use listed::Listed;

/// The list of this process. A template of `vector2 dev` sets it, and its copy again.
static LISTED: Mutex<Option<Arc<Listed>>> = Mutex::new(None);

fn now() -> Option<Arc<Listed>> {
    LISTED.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Reads the list for the app in this folder, before a file of it is imported. What is
/// wrong in the file is said when the app is made.
pub(crate) fn prepare(py: Python<'_>, folder: &Path) -> PyResult<()> {
    let flavor = std::env::var(v2_config::FLAVOR_VARIABLE).unwrap_or_else(|_| "dev".into());
    let names = Config::open(folder, &flavor, true).and_then(|mut config| config.lazy_imports());
    let names = names.unwrap_or_default();
    let all = report::on();
    let listed = (all || !names.is_empty()).then(|| Arc::new(Listed::new(names, all)));
    let any = listed.is_some();
    *LISTED.lock().unwrap_or_else(PoisonError::into_inner) = listed;
    if any { finder::install(py) } else { Ok(()) }
}

/// Runs the source of a file of the app, when it has an import that waits. False: it has
/// none, and nothing was done.
pub(crate) fn run(module: &Bound<'_, PyAny>, source: &[u8], file: &str) -> PyResult<bool> {
    match now() {
        Some(listed) if listed.named_in(source) => rewrite::run(module, source, file, &listed),
        _ => Ok(false),
    }
}
