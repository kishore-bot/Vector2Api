//! What a template imports, and the checks that say whether it may be forked.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use pyo3::prelude::*;
use pyo3::types::{PyCFunction, PyDict, PyTuple};
use v2_cli::report::{Loaded, Record};
use v2_cli::{Stamp, Target, stamp};

use super::super::load::search_path;
use super::super::loaded::{self, app_files, file_lines, folder_of, inside, modules};
use crate::values::redact;

/// What the engine loads later in every version. It is imported ahead too.
const OWN: [&str; 2] = ["vector2._loop", "vector2._logs"];

pub(super) fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").map_or(0, Iterator::count)
}

/// What is open: each number with what it leads to.
fn open_files() -> BTreeSet<(String, PathBuf)> {
    let Ok(all) = std::fs::read_dir("/proc/self/fd") else {
        return BTreeSet::new();
    };
    all.flatten()
        .filter_map(|one| {
            let to = std::fs::read_link(one.path()).ok()?;
            let harmless = to.starts_with("/proc") || to == Path::new("/dev/null") || to == Path::new("/dev/urandom");
            (!harmless).then(|| (one.file_name().to_string_lossy().into_owned(), to))
        })
        .collect()
}

/// An error of an import, without secrets and in one line.
fn text(error: PyErr) -> String {
    redact(&error.to_string())
}

/// What must hold after the imports, whatever was imported.
fn checks(before: &BTreeSet<(String, PathBuf)>) -> Result<(), String> {
    if threads() != 1 {
        return Err("an import started a thread".into());
    }
    if let Some((_, to)) = open_files().difference(before).next() {
        return Err(format!("an import left {} open", to.display()));
    }
    if crate::host::made() {
        return Err("an App was made by another file than the target".into());
    }
    Ok(())
}

fn import(py: Python<'_>, name: &str) -> Result<(), String> {
    let importlib = py.import("importlib").map_err(text)?;
    match importlib.call_method1("import_module", (name,)) {
        Ok(_) => Ok(()),
        Err(error) => Err(format!("{name} cannot be imported ahead: {}", text(error))),
    }
}

/// The libraries that the files of the app import and that the version had.
fn wanted(py: Python<'_>, folder: &Path, record: &Record) -> Vec<String> {
    let had: HashSet<&str> = record.had.iter().map(String::as_str).collect();
    let own = |name: &str| {
        let top = name.split('.').next().unwrap_or(name);
        folder.join(top).exists() || folder.join(format!("{top}.py")).exists()
    };
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for file in &record.files {
        // A file that cannot be read gives no library; the version says why.
        let Ok(imports) = loaded::imports_of(py, folder, file, false) else {
            continue;
        };
        for (base, name) in imports {
            let longer = name.map(|name| format!("{base}.{name}"));
            for one in [Some(base), longer].into_iter().flatten() {
                if had.contains(one.as_str()) && !own(&one) && seen.insert(one.clone()) {
                    found.push(one);
                }
            }
        }
    }
    found.extend(OWN.iter().map(|one| (*one).to_string()));
    found
}

/// Imports the libraries, and no file of the app. Gives the lines `path` and
/// `name` of what is now loaded.
pub(super) fn libraries(py: Python<'_>, target: &Target, record: &Record) -> Result<Vec<String>, String> {
    let folder = folder_of(target).ok_or("the folder of the app cannot be read")?;
    search_path(py, target).map_err(text)?;
    // The reading of the imports is not a part of the check below.
    let wanted = wanted(py, &folder, record);
    let before = open_files();
    for name in &wanted {
        import(py, name)?;
    }
    checks(&before)?;
    if let Some(one) = app_files(py, &folder).map_err(text)?.first() {
        return Err(format!("{} was imported with the libraries", one.path));
    }
    let sys = py.import("sys").map_err(text)?;
    let standard = sys.getattr("stdlib_module_names").map_err(text)?;
    let (mut paths, mut names) = (BTreeSet::new(), BTreeSet::new());
    for (module, file) in modules(py).map_err(text)? {
        let top = module.split('.').next().unwrap_or(&module).to_string();
        let system = standard.contains(&top).map_err(text)?;
        if let Some(file) = file.filter(|_| !system) {
            paths.insert(file);
        }
        names.insert(top);
    }
    // A package that is installed or removed changes the time of its folder.
    let search: Vec<String> = sys.getattr("path").and_then(|path| path.extract()).map_err(text)?;
    let installed = search.into_iter().filter(|one| one.ends_with("site-packages"));
    paths.extend(installed.map(PathBuf::from));
    let paths = paths.into_iter().filter_map(|one| {
        let one = one.to_str()?;
        (!one.contains('\n')).then(|| format!("path\t{one}"))
    });
    Ok(paths.chain(names.into_iter().map(|one| format!("name\t{one}"))).collect())
}

/// The module that a file of the app is, by its path.
fn module_of(path: &str) -> String {
    let name = path.strip_suffix(".py").unwrap_or(path);
    let name = name.strip_suffix("/__init__").unwrap_or(name);
    name.replace('/', ".")
}

/// The files that the target imports and that no hot file is under, in the order
/// the version had them.
fn cold_files(
    py: Python<'_>,
    target: &Target,
    folder: &Path,
    record: &Record,
    hot: &[String],
) -> PyResult<Vec<Loaded>> {
    let is_target = |one: &Loaded| loaded::is_target(one, target, folder);
    let mut known: HashSet<String> = record.files.iter().map(|one| one.module.clone()).collect();
    let hot_modules: HashSet<String> = record
        .files
        .iter()
        .filter(|one| hot.contains(&one.path) || is_target(one))
        .map(|one| one.module.clone())
        .chain(hot.iter().map(|path| module_of(path)))
        .collect();
    known.extend(hot_modules.iter().cloned());
    let graph = loaded::graph(py, folder, &record.files, &known, false)?;
    let targets = record.files.iter().filter(|one| is_target(one));
    let used = loaded::reached(&graph, targets.map(|one| one.module.clone()));
    let cold = record.files.iter().filter(|one| {
        used.contains(&one.module)
            && folder.join(&one.path).is_file()
            && loaded::reached(&graph, [one.module.clone()]).is_disjoint(&hot_modules)
    });
    Ok(cold.cloned().collect())
}

/// A file with its time and size.
type Read = (PathBuf, Stamp);

/// The other files of the app that are opened while this is on, with their time
/// and size before they are read.
struct Opened {
    on: Arc<AtomicBool>,
    files: Arc<Mutex<Vec<Read>>>,
}

impl Opened {
    fn watch(py: Python<'_>, folder: PathBuf) -> PyResult<Self> {
        let on = Arc::new(AtomicBool::new(true));
        let files: Arc<Mutex<Vec<Read>>> = Arc::default();
        let (active, seen) = (on.clone(), files.clone());
        // A hook cannot be removed, so it does nothing once it is off.
        let hook = PyCFunction::new_closure(
            py,
            None,
            None,
            move |args: &Bound<'_, PyTuple>, _: Option<&Bound<'_, PyDict>>| {
                if !active.load(Relaxed) {
                    return;
                }
                let opened = || -> PyResult<Option<PathBuf>> {
                    if args.get_item(0)?.extract::<&str>()? != "open" {
                        return Ok(None);
                    }
                    Ok(Some(args.get_item(1)?.get_item(0)?.extract()?))
                };
                let Ok(Some(path)) = opened() else {
                    return;
                };
                let code = path.extension().is_some_and(|end| end == "py" || end == "pyc");
                if !code
                    && inside(&path, &folder).is_some()
                    && let Some(now) = stamp(&path)
                {
                    seen.lock().unwrap_or_else(PoisonError::into_inner).push((path, now));
                }
            },
        )?;
        py.import("sys")?.call_method1("addaudithook", (hook,))?;
        Ok(Self { on, files })
    }

    fn end(self) -> Vec<Read> {
        self.on.store(false, Relaxed);
        std::mem::take(&mut *self.files.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Imports the cold files of the app. Gives the lines of the files that are now
/// loaded, and of the other files that were read.
pub(super) fn cold(
    py: Python<'_>,
    target: &Target,
    record: &Record,
    hot: &[String],
) -> Result<Vec<String>, String> {
    let folder = folder_of(target).ok_or("the folder of the app cannot be read")?;
    let cold = cold_files(py, target, &folder, record, hot).map_err(text)?;
    let before = open_files();
    let opened = Opened::watch(py, folder.clone()).map_err(text)?;
    // A save can come while this imports. Bytecode written now would be trusted
    // by the version that loads the new file.
    let sys = py.import("sys").map_err(text)?;
    let writes = sys.getattr("dont_write_bytecode").map_err(text)?;
    sys.setattr("dont_write_bytecode", true).map_err(text)?;
    for file in &cold {
        import(py, &file.module)?;
    }
    sys.setattr("dont_write_bytecode", writes).map_err(text)?;
    let mut data = opened.end();
    checks(&before)?;
    let held = app_files(py, &folder).map_err(text)?;
    if let Some(one) = held.iter().find(|one| hot.contains(&one.path)) {
        return Err(format!("{} is imported by a file that does not say so", one.path));
    }
    // A compiled file of the app is not watched, so its time is kept here.
    let compiled = held.iter().filter(|one| !one.path.ends_with(".py"));
    data.extend(compiled.filter_map(|one| {
        let path = folder.join(&one.path);
        stamp(&path).map(|now| (path, now))
    }));
    let data = data.into_iter().filter_map(|(path, (at, size))| {
        let path = path.to_str()?;
        (!path.contains('\n')).then(|| format!("data\t{at}\t{size}\t{path}"))
    });
    Ok(file_lines(&held).chain(data).collect())
}

#[cfg(test)]
mod tests {
    use super::module_of;

    #[test]
    fn a_path_is_a_module() {
        assert_eq!(module_of("features/orders/api.py"), "features.orders.api");
        assert_eq!(module_of("features/orders/__init__.py"), "features.orders");
    }
}
