//! What this process has imported of the app, and which file imports which. A
//! file is named by its path from the folder of the app, with `/`.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use v2_cli::Target;
use v2_cli::report::{Loaded, Record};
#[cfg(target_os = "linux")]
use v2_cli::report::file_line;

use crate::circles::running;
use crate::declare::base_of;

/// The folder of the app, without links and dots.
pub(super) fn folder_of(target: &Target) -> Option<PathBuf> {
    let folder = target.folder();
    let folder = match folder.as_os_str().is_empty() {
        true => PathBuf::from("."),
        false => folder,
    };
    std::fs::canonicalize(folder).ok()
}

/// The path from the folder, when the file is one of the app and not of a
/// package or of a hidden folder.
pub(super) fn inside(file: &Path, folder: &Path) -> Option<String> {
    let whole = std::path::absolute(file).ok()?;
    // `..` or a link in the way to the folder: the real path tells.
    let real;
    let rest = match whole.strip_prefix(folder) {
        Ok(rest) if !rest.components().any(|part| part == Component::ParentDir) => rest,
        _ => {
            real = std::fs::canonicalize(file).ok()?;
            real.strip_prefix(folder).ok()?
        }
    };
    let mut parts = Vec::new();
    for part in rest.components() {
        let Component::Normal(part) = part else {
            return None;
        };
        let part = part.to_str()?;
        if part.starts_with('.') || part == "site-packages" || part.contains(['\n', '\t']) {
            return None;
        }
        parts.push(part);
    }
    Some(parts.join("/"))
}

/// Whether this file of the app is the one that the command names.
pub(super) fn is_target(file: &Loaded, target: &Target, folder: &Path) -> bool {
    match target.is_file() {
        true => inside(Path::new(&target.source), folder).as_deref() == Some(&file.path),
        false => file.module == target.source,
    }
}

/// Each module in `sys.modules` with its file, in the order of the imports.
pub(super) fn modules(py: Python<'_>) -> PyResult<Vec<(String, Option<PathBuf>)>> {
    let all = py.import("sys")?.getattr("modules")?.cast_into::<PyDict>()?;
    let mut found = Vec::new();
    for (name, module) in all.copy()?.iter() {
        let Ok(name) = name.extract::<String>() else {
            continue;
        };
        let file = module.getattr("__file__").ok();
        found.push((name, file.and_then(|file| file.extract::<PathBuf>().ok())));
    }
    Ok(found)
}

/// The files of the app that are imported.
pub(super) fn app_files(py: Python<'_>, folder: &Path) -> PyResult<Vec<Loaded>> {
    let files = modules(py)?.into_iter().filter_map(|(module, file)| {
        let path = inside(&file?, folder)?;
        (module != "__main__" && module != "__mp_main__").then_some(Loaded { module, path })
    });
    Ok(files.collect())
}

/// What a version tells after its import. None when it cannot be read: then no
/// template is made of it.
pub(super) fn record(py: Python<'_>, target: &Target) -> Option<Record> {
    let folder = folder_of(target)?;
    let had = modules(py).ok()?.into_iter().map(|(name, _)| name).collect();
    Some(Record {
        files: app_files(py, &folder).ok()?,
        had,
    })
}

/// One `import` that runs with the file: the module of `from`, and the name.
pub(super) fn imports_of(
    py: Python<'_>,
    folder: &Path,
    file: &Loaded,
    in_functions: bool,
) -> PyResult<Vec<(String, Option<String>)>> {
    let ast = py.import("ast")?;
    let bytes = std::fs::read(folder.join(&file.path))?;
    let tree = ast.call_method1("parse", (PyBytes::new(py, &bytes), &file.path))?;
    let from = ast.getattr("ImportFrom")?;
    let is_package = file.path.ends_with("__init__.py");
    let mut found = Vec::new();
    let nodes = match in_functions {
        false => running(&ast, &tree)?,
        true => every(&ast, &tree)?,
    };
    for node in nodes {
        let base = match node.is_instance(&from)? {
            true => Some(base_of(&node, &file.module, is_package)?),
            false => None,
        };
        for alias in node.getattr("names")?.try_iter()? {
            let name: String = alias?.getattr("name")?.extract()?;
            found.push(match &base {
                Some(base) => (base.clone(), Some(name)),
                None => (name, None),
            });
        }
    }
    Ok(found)
}

/// Every import of the file, also one that only a call of a function runs.
fn every<'py>(ast: &Bound<'py, PyModule>, tree: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let (plain, from) = (ast.getattr("Import")?, ast.getattr("ImportFrom")?);
    let mut found = Vec::new();
    for node in ast.call_method1("walk", (tree,))?.try_iter()? {
        let node = node?;
        if node.is_instance(&plain)? || node.is_instance(&from)? {
            found.push(node);
        }
    }
    Ok(found)
}

/// `a.b.c` gives `a`, `a.b` and itself: an import runs the packages first.
fn with_packages(module: &str) -> impl Iterator<Item = &str> {
    let dots = module.match_indices('.').map(|(at, _)| &module[..at]);
    dots.chain([module])
}

/// For each module of the app, the modules of the app that its import runs.
pub(super) fn graph(
    py: Python<'_>,
    folder: &Path,
    files: &[Loaded],
    known: &HashSet<String>,
    in_functions: bool,
) -> PyResult<HashMap<String, Vec<String>>> {
    let mut graph = HashMap::new();
    for file in files {
        let mut to: Vec<String> = with_packages(&file.module)
            .filter(|one| *one != file.module)
            .map(String::from)
            .collect();
        if file.path.ends_with(".py") && folder.join(&file.path).is_file() {
            for (base, name) in imports_of(py, folder, file, in_functions)? {
                let longer = name.map(|name| format!("{base}.{name}"));
                let target = longer.filter(|one| known.contains(one)).unwrap_or(base);
                to.extend(with_packages(&target).map(String::from));
            }
        }
        to.retain(|one| known.contains(one) && *one != file.module);
        graph.insert(file.module.clone(), to);
    }
    Ok(graph)
}

/// The modules that the import of `roots` runs, the roots among them.
pub(super) fn reached(
    graph: &HashMap<String, Vec<String>>,
    roots: impl IntoIterator<Item = String>,
) -> HashSet<String> {
    let mut found: HashSet<String> = HashSet::new();
    let mut next: Vec<String> = roots.into_iter().collect();
    while let Some(module) = next.pop() {
        if let Some(to) = graph.get(&module)
            && !found.contains(&module)
        {
            next.extend(to.iter().cloned());
        }
        found.insert(module);
    }
    found
}

/// For a service of a split app, the lines `reach<TAB>PATH` of the files that its
/// features and `core/` import. None for every other app. A file that cannot be
/// read gives no line at all: then the service is started again for any change.
pub(super) fn reach(py: Python<'_>, target: &Target) -> Option<Vec<String>> {
    let features = std::env::var(v2_cli::REACH_VARIABLE).ok()?;
    let found = || -> PyResult<Vec<String>> {
        let Some(folder) = folder_of(target) else {
            return Ok(Vec::new());
        };
        let mut files = app_files(py, &folder)?;
        // Restart when unsure: a feature whose name is not its folder, or a
        // target that hands classes to the app itself.
        let named = features.split(',').all(|feature| {
            let under = format!("features/{feature}/");
            files.iter().any(|one| one.path.contains(&under))
        });
        let target_file = files.iter().find(|one| is_target(one, target, &folder));
        if !named || target_file.is_none_or(|one| hands_over(&folder.join(&one.path))) {
            return Ok(Vec::new());
        }
        // The target imports every feature, so it says nothing about a service.
        files.retain(|one| !is_target(one, target, &folder));
        let known: HashSet<String> = files.iter().map(|one| one.module.clone()).collect();
        // Also what a function imports later: a change there has to restart too.
        let graph = graph(py, &folder, &files, &known, true)?;
        let own = |path: &str| {
            path.split('/').any(|part| part == "core")
                || features.split(',').any(|feature| {
                    path.contains(&format!("features/{feature}/"))
                })
        };
        let roots = files.iter().filter(|one| own(&one.path));
        let reached = reached(&graph, roots.map(|one| one.module.clone()));
        let kept = files.iter().filter(|one| reached.contains(&one.module));
        Ok(kept.map(|one| format!("reach\t{}", one.path)).collect())
    };
    Some(found().unwrap_or_default())
}

/// Whether the file may give `App` a provider or a replacement of its own,
/// which can come from any feature. True when it cannot be read.
fn hands_over(file: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else {
        return true;
    };
    let tight: String = text.chars().filter(|one| !one.is_whitespace()).collect();
    tight.contains("provide=") || tight.contains("replace=")
}

/// The lines of the files of the app for the answer of a template.
#[cfg(target_os = "linux")]
pub(super) fn file_lines(files: &[Loaded]) -> impl Iterator<Item = String> {
    files.iter().map(|one| file_line(&one.module, &one.path))
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::{Loaded, graph, inside, reached, with_packages};


    #[test]
    fn a_module_runs_its_packages() {
        let all: Vec<&str> = with_packages("a.b.c").collect();
        assert_eq!(all, ["a", "a.b", "a.b.c"]);
    }

    #[test]
    fn files_of_packages_and_hidden_folders_are_not_of_the_app() {
        let folder = std::path::absolute("app").unwrap_or_default();
        let found = inside(&folder.join("features/a.py"), &folder);
        assert_eq!(found.as_deref(), Some("features/a.py"));
        assert!(inside(&folder.join(".venv/lib/x.py"), &folder).is_none());
        assert!(inside(&folder.join("v/site-packages/x.py"), &folder).is_none());
        assert!(inside(std::path::Path::new("/elsewhere/x.py"), &folder).is_none());
    }

    #[test]
    fn a_service_restarts_for_an_import_inside_a_function() {
        let folder = std::env::temp_dir().join(format!("v2-reach-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.py"), "def one():\n    from b import two\n").unwrap();
        std::fs::write(folder.join("b.py"), "two = 2\n").unwrap();
        let files = ["a", "b"].map(|one| Loaded { module: one.into(), path: format!("{one}.py") });
        let known = HashSet::from(["a".to_string(), "b".to_string()]);
        pyo3::Python::initialize();
        pyo3::Python::attach(|py| {
            let at_import = graph(py, &folder, &files, &known, false).unwrap();
            assert!(at_import["a"].is_empty(), "{at_import:?}");
            let ever = graph(py, &folder, &files, &known, true).unwrap();
            assert_eq!(ever["a"], ["b"]);
        });
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_circle_ends() {
        let graph = HashMap::from([
            ("a".to_string(), vec!["b".to_string()]),
            ("b".to_string(), vec!["a".to_string()]),
        ]);
        let found = reached(&graph, ["a".to_string()]);
        assert_eq!(found, HashSet::from(["a".to_string(), "b".to_string()]));
    }
}
