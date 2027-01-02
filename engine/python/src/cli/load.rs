//! Imports the app that the command names, from a file or a module.

use std::path::{Path, PathBuf};

use pyo3::exceptions::{PyImportError, PyModuleNotFoundError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use v2_cli::Target;

use super::{Failed, pointer};
use crate::declare::load_names;
use crate::errors::StartupError;
use crate::host::App;

/// Imports the app named by `target`. Errors leave nothing half loaded behind.
pub(super) fn load<'py>(py: Python<'py>, target: &Target) -> Result<Bound<'py, App>, Failed> {
    let module = if target.is_file() {
        load_file(py, target)
    } else {
        load_module(py, target)
    };
    let module = module.map_err(|failed| match failed {
        Failed::Raise(error) => not_installed(py, unknown_type(py, target, error)),
        said => said,
    })?;
    find_app(&module, target)
}

/// A type with an unknown name becomes an error of the start, shown like all others.
fn unknown_type(py: Python<'_>, target: &Target, error: PyErr) -> PyErr {
    let folder = std::path::absolute(target.folder()).unwrap_or_else(|_| target.folder());
    let Some(text) = pointer::unknown_type(py, &error, &folder) else {
        return error;
    };
    let pointed = StartupError::new_err(text);
    pointed.set_traceback(py, error.traceback(py));
    pointed
}

/// An import of `vector2.NAME` for a module of the catalog that is not installed
/// says how to install it. Any other error stays as it is.
fn not_installed(py: Python<'_>, error: PyErr) -> Failed {
    if !error.is_instance_of::<PyImportError>(py) {
        return Failed::Raise(error);
    }
    let text = |key: &str| {
        let value = error.value(py).getattr(key).ok()?;
        value.extract::<Option<String>>().ok().flatten()
    };
    // `import vector2.mail` names the module that was not found; `from vector2
    // import mail` names the package and, apart from it, what it did not have. A
    // wrong name from an installed module is neither, and keeps its traceback.
    let absent = error.is_instance_of::<PyModuleNotFoundError>(py);
    let name = match text("name") {
        Some(package) if package == "vector2" => text("name_from"),
        Some(full) if absent => full.strip_prefix("vector2.").map(str::to_owned),
        _ => None,
    };
    let known = name
        .as_deref()
        .and_then(v2_cli::catalog::installable)
        .is_some_and(|module| module.state != v2_cli::catalog::State::Planned);
    match name {
        Some(name) if known => Failed::Say(format!(
            "the app imports vector2.{name}, which is not installed. Run: vector2 install {name}"
        )),
        _ => Failed::Raise(error),
    }
}

/// Puts the folder of the app first in `sys.path`, as the import of the target
/// needs it, and reads which libraries wait. A template does the same before it imports
/// ahead.
pub(super) fn search_path(py: Python<'_>, target: &Target) -> PyResult<()> {
    let folder = match target.is_file() {
        true => target.folder().display().to_string(),
        false => String::new(),
    };
    py.import("sys")?.getattr("path")?.call_method1("insert", (0, folder))?;
    crate::imports::prepare(py, &target.folder())
}

fn load_file<'py>(py: Python<'py>, target: &Target) -> Result<Bound<'py, PyAny>, Failed> {
    let path = PathBuf::from(&target.source);
    if !path.is_file() {
        return Err(Failed::Say(format!("no such file: {}", target.source)));
    }
    let sys = py.import("sys")?;
    search_path(py, target)?;
    let stem = path
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    let origin = std::path::absolute(&path).map_err(|error| Failed::Say(error.to_string()))?;
    let origin = origin.display().to_string();
    let importlib = py.import("importlib.util")?;
    let spec = importlib.call_method1("spec_from_file_location", (&stem, &origin))?;
    if spec.is_none() {
        return Err(Failed::Say(format!("cannot load {}", target.source)));
    }
    let module = importlib.call_method1("module_from_spec", (&spec,))?;
    let modules = sys.getattr("modules")?;
    modules.set_item(&stem, &module)?;
    if let Err(error) = exec_file(py, &module, &path, &origin) {
        // A half loaded module must not be found by a later import.
        let _ = modules.del_item(&stem);
        return Err(Failed::Raise(error));
    }
    Ok(module)
}

/// Compiles the source each time. The bytecode cache compares whole seconds and
/// the size, so a quick edit of the same size would run the old code.
fn exec_file(py: Python<'_>, module: &Bound<'_, PyAny>, path: &Path, origin: &str) -> PyResult<()> {
    let bytes = std::fs::read(path)?;
    if crate::imports::run(module, &bytes, origin)? {
        return Ok(());
    }
    let builtins = py.import("builtins")?;
    let options = PyDict::new(py);
    options.set_item("dont_inherit", true)?;
    let code = builtins.call_method(
        "compile",
        (PyBytes::new(py, &bytes), origin, "exec"),
        Some(&options),
    )?;
    builtins
        .getattr("exec")?
        .call1((code, module.getattr("__dict__")?))?;
    Ok(())
}

fn load_module<'py>(py: Python<'py>, target: &Target) -> Result<Bound<'py, PyAny>, Failed> {
    search_path(py, target)?;
    let importlib = py.import("importlib")?;
    match importlib.call_method1("import_module", (&target.source,)) {
        Ok(module) => Ok(module),
        Err(error) => {
            // The name of the module that is missing (a ModuleNotFoundError has it).
            let name = error
                .value(py)
                .getattr("name")
                .ok()
                .and_then(|name| name.extract::<Option<String>>().ok());
            let dotted = format!("{}.", target.source);
            if let Some(name) = name.flatten()
                && error.is_instance_of::<PyImportError>(py)
                && dotted
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
            {
                return Err(Failed::Say(format!("no such module: {}", target.source)));
            }
            Err(Failed::Raise(error))
        }
    }
}

/// The one App of the module, or the one named by `:name`.
fn find_app<'py>(module: &Bound<'py, PyAny>, target: &Target) -> Result<Bound<'py, App>, Failed> {
    let source = &target.source;
    // `lazy from shop.main import app`: the App is behind a name that nobody used yet.
    load_names(module)?;
    if let Some(name) = &target.name {
        let found = module
            .getattr(name.as_str())
            .ok()
            .and_then(|found| found.cast_into::<App>().ok());
        return found
            .ok_or_else(|| Failed::Say(format!("{source} has no App with the name {name}")));
    }
    let mut found: Vec<(String, Bound<'py, App>)> = Vec::new();
    let vars = module
        .getattr("__dict__")?
        .cast_into::<PyDict>()
        .map_err(PyErr::from)?;
    for (key, value) in vars.iter() {
        let Ok(app) = value.cast_into::<App>() else {
            continue;
        };
        if !found.iter().any(|(_, seen)| seen.as_ptr() == app.as_ptr()) {
            found.push((key.extract()?, app));
        }
    }
    match found.len() {
        0 => Err(Failed::Say(format!("{source} has no App"))),
        1 => Ok(found.remove(0).1),
        _ => {
            let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
            let first = names[0];
            Err(Failed::Say(format!(
                "{source} has more than one App: {}. Write {source}:{first}",
                names.join(", ")
            )))
        }
    }
}
