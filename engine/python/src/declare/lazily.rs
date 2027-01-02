//! `lazy import` of Python 3.15 in the files of an app. The engine must see all of
//! the app at the start: a class behind a lazy name would be missing. So the names
//! that lead into the app are loaded here, before anything is read. Those of
//! libraries stay lazy, and one that is not installed stops the start.

use std::collections::{HashMap, HashSet};
use std::path::MAIN_SEPARATOR;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyModule, PyType};

use crate::errors::stop;
use crate::host::Libraries;

/// Where a lazy name leads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leads {
    App,
    Library,
    Nowhere,
}

struct Names<'py> {
    kind: Bound<'py, PyType>,
    libraries: Libraries,
    /// By the first part of the name: `a` of `a.b.C`.
    known: HashMap<String, Leads>,
}

/// Loads what the app has behind lazy names, in every module of it that is loaded,
/// and in those that this loads.
pub(crate) fn load_app(py: Python<'_>) -> PyResult<()> {
    let Some(mut names) = Names::new(py)? else { return Ok(()) };
    let modules = py.import("sys")?.getattr("modules")?.cast_into::<PyDict>()?;
    let mut seen = HashSet::new();
    loop {
        // A copy: loading one adds others.
        let mut more = false;
        for module in modules.values() {
            if seen.insert(module.as_ptr() as usize) && let Ok(module) = module.cast::<PyModule>() {
                more |= names.of_module(module)?;
            }
        }
        if !more {
            return Ok(());
        }
    }
}

/// The same for one module: the file that `vector2` was given.
pub(crate) fn load_names(module: &Bound<'_, PyAny>) -> PyResult<()> {
    if let (Some(mut names), Ok(module)) = (Names::new(module.py())?, module.cast::<PyModule>()) {
        names.of_module(module)?;
    }
    Ok(())
}

/// Where the import of this name would lead. It loads nothing.
pub(crate) fn leads_to(py: Python<'_>, name: &str) -> PyResult<Leads> {
    lead(py, &Libraries::of(py)?, name.split('.').next().unwrap_or(name))
}

/// The same for the first part of a name.
fn lead(py: Python<'_>, libraries: &Libraries, first: &str) -> PyResult<Leads> {
    let modules = py.import("sys")?.getattr("modules")?.cast_into::<PyDict>()?;
    // Looking for the first part imports nothing.
    let spec = match modules.get_item(first)? {
        Some(module) => Some(module.getattr("__spec__")?),
        None => py.import("importlib.util")?.call_method1("find_spec", (first,)).map(Some)?,
    };
    Ok(match spec {
        Some(spec) if !spec.is_none() => match place(&spec)? {
            Some(place) if !libraries.has(&place) => Leads::App,
            _ => Leads::Library,
        },
        // A module that was put into `sys.modules` by hand is there.
        _ if modules.contains(first)? => Leads::Library,
        _ => Leads::Nowhere,
    })
}

impl<'py> Names<'py> {
    /// None: a Python without lazy imports.
    fn new(py: Python<'py>) -> PyResult<Option<Self>> {
        let Some(kind) = py.import("types")?.getattr_opt("LazyImportType")? else { return Ok(None) };
        Ok(Some(Self { kind: kind.cast_into()?, libraries: Libraries::of(py)?, known: HashMap::new() }))
    }

    /// True: something was loaded.
    fn of_module(&mut self, module: &Bound<'py, PyModule>) -> PyResult<bool> {
        let names = module.dict();
        let file = names.get_item("__file__")?.and_then(|file| file.extract::<String>().ok());
        let Some(file) = file.filter(|file| !self.libraries.has(file)) else { return Ok(false) };
        let mut loaded = false;
        // A copy too: a module that is loaded may set names of this one.
        for pair in PyList::new(names.py(), names.items())?.iter() {
            let (key, value): (Bound<'py, PyAny>, Bound<'py, PyAny>) = pair.extract()?;
            if !value.get_type().is(&self.kind) {
                continue;
            }
            // `<lazy_import 'a.b.C'>`: the only way to know the name and not load it.
            let shown = value.repr()?.to_string_lossy().into_owned();
            let Some(name) = shown.split('\'').nth(1).map(str::to_owned) else { continue };
            match self.leads(names.py(), &name)? {
                Leads::Library => {}
                // Such as the file that makes this very app: its import is going on.
                Leads::App if begun(names.py(), &name)? => {}
                Leads::App => {
                    let found = value.call_method0("resolve")?;
                    // For `import a.b` Python loads `a` and leaves `b` for its first use.
                    if let Ok(package) = found.cast::<PyModule>()
                        && name.strip_prefix(package.name()?.to_str()?).is_some_and(|rest| rest.starts_with('.'))
                    {
                        names.py().import("importlib")?.call_method1("import_module", (&name,))?;
                    }
                    names.set_item(key, found)?;
                    loaded = true;
                }
                Leads::Nowhere => {
                    let first = name.split('.').next().unwrap_or(&name);
                    stop!(
                        "{}: the lazy import of {name} would fail at its first use: {first} is not installed. \
                         Install it, or remove the line.",
                        line_of(&file, first)
                    );
                }
            }
        }
        Ok(loaded)
    }

    fn leads(&mut self, py: Python<'py>, name: &str) -> PyResult<Leads> {
        let first = name.split('.').next().unwrap_or(name);
        if let Some(known) = self.known.get(first) {
            return Ok(*known);
        }
        let leads = lead(py, &self.libraries, first)?;
        self.known.insert(first.to_owned(), leads);
        Ok(leads)
    }
}

/// Whether a module on the way to this name runs its file at this moment.
fn begun(py: Python<'_>, name: &str) -> PyResult<bool> {
    let modules = py.import("sys")?.getattr("modules")?.cast_into::<PyDict>()?;
    let ends = name.match_indices('.').map(|(at, _)| at).chain([name.len()]);
    for end in ends {
        let Some(module) = modules.get_item(&name[..end])? else { break };
        let spec = module.getattr_opt("__spec__")?;
        // Python's own import looks at the same mark.
        let running = spec.map(|spec| spec.getattr_opt("_initializing")).transpose()?.flatten();
        if running.is_some_and(|running| running.is_truthy().unwrap_or(false)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The file of a module, or the folder of a package without `__init__.py`. None: it
/// is part of Python itself.
fn place(spec: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let origin = spec.getattr("origin")?.extract::<Option<String>>()?;
    if let Some(origin) = origin.filter(|origin| origin.contains(MAIN_SEPARATOR)) {
        return Ok(Some(origin));
    }
    let folders = spec.getattr("submodule_search_locations")?;
    if folders.is_none() {
        return Ok(None);
    }
    folders.try_iter()?.next().map(|folder| folder?.extract::<String>()).transpose()
}

/// `file:line` of the import, or the file alone.
fn line_of(file: &str, first: &str) -> String {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let imports = |line: &str| {
        let line = line.trim_start();
        ["lazy ", "import ", "from "].iter().any(|word| line.starts_with(word))
            && line.split(|one: char| !(one.is_alphanumeric() || one == '_')).any(|word| word == first)
    };
    match text.lines().position(imports) {
        Some(at) => format!("{file}:{}", at + 1),
        None => file.to_owned(),
    }
}
