//! The names of the list, and whether they can be on it.

use std::path::PathBuf;

use pyo3::prelude::*;
use pyo3::types::PyList;

use crate::declare::{Leads, leads_to};
use crate::errors::stop;

pub(super) struct Listed {
    names: Vec<String>,
    /// `check --imports`: every library.
    all: bool,
}

/// `google.cloud` covers itself and `google.cloud.storage`.
pub(super) fn covers(listed: &str, name: &str) -> bool {
    name.strip_prefix(listed).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

impl Listed {
    pub(super) fn new(names: Vec<String>, all: bool) -> Self {
        Self { names, all }
    }

    fn named(&self, name: &str) -> bool {
        self.names.iter().any(|listed| covers(listed, name))
    }

    pub(super) fn has(&self, py: Python<'_>, name: &str) -> PyResult<bool> {
        Ok(self.named(name) || (self.all && is_library(py, name)?))
    }

    /// Whether a text may import one of them. Most files do not, and stay as they are.
    pub(super) fn named_in(&self, source: &[u8]) -> bool {
        self.all || self.names.iter().any(|listed| {
            let first = listed.split('.').next().unwrap_or(listed).as_bytes();
            source.windows(first.len().max(1)).any(|part| part == first)
        })
    }
}

/// Something of others: no part of Python, the engine or the app.
pub(super) fn is_library(py: Python<'_>, name: &str) -> PyResult<bool> {
    let first = name.split('.').next().unwrap_or(name);
    let python = py.import("sys")?.getattr("stdlib_module_names")?.contains(first)?;
    Ok(!python && first != "vector2" && leads_to(py, first)? == Leads::Library)
}

/// Refuses what cannot wait or is not there.
pub(crate) fn check(py: Python<'_>, names: &[String]) -> PyResult<()> {
    for name in names {
        let part = |part: &str| !part.is_empty() && part.chars().all(|one| one.is_alphanumeric() || one == '_');
        if !name.split('.').all(part) {
            stop!("[imports] lazy has {name:?}, which is no name of a module, such as \"pandas\" or \"google.cloud.storage\".");
        }
        if covers("vector2", name) {
            stop!("[imports] lazy has {name:?}, a part of the engine, which needs it at the start. Take it out.");
        }
        match leads_to(py, name)? {
            Leads::Library if there(py, name)? => {}
            Leads::App => stop!(
                "[imports] lazy has {name:?}, a part of the app. The engine must see it at the start. Take it out."
            ),
            _ => stop!("[imports] lazy has {name:?}, which is not installed.{}", near(py, name)?),
        }
    }
    Ok(())
}

/// Whether each part of the name is a file or a folder below the one before. Python
/// itself could only say it after an import of the first parts.
fn there(py: Python<'_>, name: &str) -> PyResult<bool> {
    let mut parts = name.split('.');
    let first = parts.next().unwrap_or(name);
    if name == first || py.import("sys")?.getattr("modules")?.contains(name)? {
        return Ok(true);
    }
    let spec = py.import("importlib.util")?.call_method1("find_spec", (first,))?;
    let folders = spec.getattr("submodule_search_locations")?;
    if folders.is_none() {
        return Ok(false);
    }
    let folders: PyResult<Vec<PathBuf>> = folders.try_iter()?.map(|folder| folder?.extract()).collect();
    let mut folders = folders?;
    // Such as a library in a zip file: only its import can say it.
    if !folders.iter().any(|folder| folder.is_dir()) {
        return Ok(true);
    }
    for part in parts {
        let file = |folder: &PathBuf| {
            let mut files = std::fs::read_dir(folder).into_iter().flatten().flatten();
            // `part.py`, `part.pyd`, `part.cpython-314-x86_64-linux-gnu.so`
            files.any(|file| file.file_name().to_str().and_then(|name| name.split_once('.')).is_some_and(|(stem, _)| stem == part))
        };
        let any = folders.iter().any(file);
        folders = folders.iter().map(|folder| folder.join(part)).filter(|folder| folder.is_dir()).collect();
        if folders.is_empty() && !any {
            return Ok(false);
        }
    }
    Ok(true)
}

/// ` Did you mean pandas?`, or how to go on.
fn near(py: Python<'_>, name: &str) -> PyResult<String> {
    let names = PyList::empty(py);
    for module in py.import("pkgutil")?.call_method0("iter_modules")?.try_iter()? {
        names.append(module?.getattr("name")?)?;
    }
    let found: Vec<String> = py.import("difflib")?.call_method1("get_close_matches", (name, names, 1))?.extract()?;
    Ok(match found.first() {
        Some(near) => format!(" Did you mean {near}?"),
        None => " Install it, or take it out.".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::Listed;

    #[test]
    fn a_name_covers_what_is_below_it() {
        let listed = Listed::new(vec!["pandas".into(), "google.cloud".into()], false);
        for (name, wanted) in [
            ("pandas", true),
            ("pandas.io", true),
            ("pandas_stubs", false),
            ("google", false),
            ("google.cloud", true),
            ("google.cloud.storage", true),
            ("google.cloudy", false),
        ] {
            assert_eq!(listed.named(name), wanted, "{name}");
        }
        assert!(listed.named_in(b"import google\n") && !listed.named_in(b"import json\n") && !listed.named_in(b""));
    }
}
