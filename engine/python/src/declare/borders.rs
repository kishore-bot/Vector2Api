//! Reads the imports of the files of the features and of `core/`, and holds them
//! to the borders of `v2_inject::imports`. Only in the flavor `dev` and in
//! `vector2 check`, because it reads every file. Python's `ast` parses; no code
//! of these files runs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use v2_inject::imports::{self, Area, Home, Target};
use v2_inject::layers;
use v2_studio_format::{Level, Problem};

use super::feature::Features;
use crate::checking::{self, at, problem, with_fix};
use crate::circles::{self, Imports};

/// A feature, or `core/`, with its folder.
struct Folder {
    path: PathBuf,
    module: String,
    core: bool,
}

/// One file to read.
struct Source {
    path: PathBuf,
    module: String,
    core: bool,
}

/// What breaks a border, in the order of the files. `root` is the folder of the
/// app, which places are written from.
pub(crate) fn borders(
    py: Python<'_>,
    features: &Features<'_>,
    root: &Path,
    apart: bool,
) -> PyResult<Vec<Problem>> {
    let (areas, folders) = folders(py, features, root)?;
    if areas.is_empty() {
        return Ok(Vec::new());
    }
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    // The folders of `core/` come last, so a file is read as core only once.
    for folder in &folders {
        collect(&folder.path, &folder.module, folder.core, &mut seen, &mut sources);
    }
    let ast = py.import("ast")?;
    let mut found = Vec::new();
    let mut files = Vec::with_capacity(sources.len());
    for source in &sources {
        read(&ast, source, &areas, root, apart, &mut found, &mut files)?;
    }
    // Warnings. They are told here and never stop the start.
    circles::warn(circles::imports(&files, root));
    Ok(found)
}

/// The features that are packages, and `core/` next to them. A feature that is
/// one file has no inside to keep to itself.
fn folders(
    py: Python<'_>,
    features: &Features<'_>,
    root: &Path,
) -> PyResult<(Vec<Area>, Vec<Folder>)> {
    let modules = py.import("sys")?.getattr("modules")?;
    let modules = modules.cast::<PyDict>()?;
    let (mut areas, mut folders, mut cores) = (Vec::new(), Vec::new(), Vec::new());
    let all: Vec<_> = features.list.iter().map(|one| one.get()).collect();
    for feature in &all {
        let shared = all.iter().filter(|one| one.package == feature.package);
        if feature.package == "__main__" || shared.count() > 1 {
            continue;
        }
        let Some(module) = modules.get_item(&feature.package)? else {
            continue;
        };
        let Some(paths) = module.getattr_opt("__path__")? else {
            continue;
        };
        let Some(first) = paths.try_iter()?.next() else {
            continue;
        };
        let path: PathBuf = first?.extract()?;
        areas.push(Area {
            name: feature.name.clone(),
            package: feature.package.clone(),
        });
        // `core/` lies next to the folder that holds the features.
        let parts: Vec<&str> = feature.package.split('.').collect();
        let above = match parts.len() {
            1 => path.parent(),
            _ => path.parent().and_then(Path::parent),
        };
        if let Some(above) = above {
            let mut module: Vec<&str> = parts[..parts.len().saturating_sub(2)].to_vec();
            module.push("core");
            cores.push((above.join("core"), module.join(".")));
        }
        folders.push(Folder {
            path,
            module: feature.package.clone(),
            core: false,
        });
    }
    cores.push((root.join("core"), "core".to_owned()));
    let mut seen = HashSet::new();
    for (path, module) in cores {
        if path.is_dir() && seen.insert(path.clone()) {
            folders.push(Folder {
                path,
                module,
                core: true,
            });
        }
    }
    Ok((areas, folders))
}

/// The Python files below a folder. Tests may look inside every feature, so they
/// are left out.
fn collect(
    folder: &Path,
    module: &str,
    core: bool,
    seen: &mut HashSet<PathBuf>,
    found: &mut Vec<Source>,
) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if path.is_dir() {
            let skipped = name.starts_with('.') || name == "__pycache__" || name == "tests";
            if !skipped {
                let below = format!("{module}.{name}");
                collect(&path, &below, core, seen, found);
            }
            continue;
        }
        let Some(stem) = name.strip_suffix(".py") else {
            continue;
        };
        if stem.starts_with("test_") || stem.ends_with("_test") || stem == "conftest" {
            continue;
        }
        if !seen.insert(path.clone()) {
            continue;
        }
        let module = match stem {
            "__init__" => module.to_owned(),
            _ => format!("{module}.{stem}"),
        };
        found.push(Source { path, module, core });
    }
}

/// The path from the folder of the app, with `/`.
pub(crate) fn shown(path: &Path, root: &Path) -> String {
    let inside = path.strip_prefix(root).unwrap_or(path);
    inside.to_string_lossy().replace('\\', "/")
}

/// Every name that one file imports.
fn read(
    ast: &Bound<'_, PyModule>,
    source: &Source,
    areas: &[Area],
    root: &Path,
    apart: bool,
    found: &mut Vec<Problem>,
    files: &mut Vec<Imports>,
) -> PyResult<()> {
    let home = match source.core {
        true => Home::Core,
        false => match imports::holder(areas, &source.module) {
            Some(own) => Home::Feature(own, &source.module),
            None => return Ok(()),
        },
    };
    let py = ast.py();
    let file = shown(&source.path, root);
    let Ok(bytes) = std::fs::read(&source.path) else {
        found.push(problem("border.read", format!("{file} cannot be read")));
        return Ok(());
    };
    let tree = match ast.call_method1("parse", (PyBytes::new(py, &bytes), &file)) {
        Ok(tree) => tree,
        Err(error) => {
            let line = error.value(py).getattr("lineno").and_then(|line| line.extract());
            let text = format!("{file} is not valid Python: {}", error.value(py));
            found.push(at(problem("python.syntax", text), file, line.unwrap_or(1), 1));
            return Ok(());
        }
    };
    files.push(Imports {
        module: source.module.clone(),
        file: file.clone(),
        found: run_at_import(ast, &tree, source)?,
    });
    let lines: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    let (plain, from) = (ast.getattr("Import")?, ast.getattr("ImportFrom")?);
    let is_package = source.path.file_name().is_some_and(|name| name == "__init__.py");
    let mut places = HashSet::new();
    for node in ast.call_method1("walk", (tree,))?.try_iter()? {
        let node = node?;
        let relative = node.is_instance(&from)?;
        if !relative && !node.is_instance(&plain)? {
            continue;
        }
        let line: usize = node.getattr("lineno")?.extract()?;
        let offset: usize = node.getattr("col_offset")?.extract()?;
        let base = match relative {
            true => base_of(&node, &source.module, is_package)?,
            false => String::new(),
        };
        for alias in node.getattr("names")?.try_iter()? {
            let name: String = alias?.getattr("name")?.extract()?;
            let full = match base.is_empty() {
                true => name,
                false => format!("{base}.{name}"),
            };
            let target = Target { full: &full };
            let broken = imports::check(areas, &home, target, apart).or_else(|| {
                // The order of the files is for `vector2 check` alone.
                let order = checking::active();
                order.then(|| layers::check(areas, &home, target, apart)).flatten()
            });
            let Some(broken) = broken else {
                continue;
            };
            // `from a.b import c, d` is one line to change.
            if !places.insert((line, offset, broken.code)) {
                continue;
            }
            // The offset counts bytes; a column counts characters.
            let before = lines.get(line - 1).and_then(|text| text.get(..offset));
            let column = before.map_or(0, |text| String::from_utf8_lossy(text).chars().count());
            let mut one = with_fix(problem(broken.code, broken.text), broken.fix);
            // A warning, and in a monolith only told.
            if broken.code == "border.direction" {
                one.level = if apart { Level::Warning } else { Level::Info };
            }
            found.push(at(one, file.clone(), line as u32, column as u32 + 1));
        }
    }
    Ok(())
}

/// The imports that run with the file, for the circles among the files.
fn run_at_import<'py>(
    ast: &Bound<'py, PyModule>,
    tree: &Bound<'py, PyAny>,
    source: &Source,
) -> PyResult<Vec<(u32, String, Option<String>)>> {
    let from = ast.getattr("ImportFrom")?;
    let is_package = source.path.file_name().is_some_and(|name| name == "__init__.py");
    let mut found = Vec::new();
    for node in circles::running(ast, tree)? {
        let line: u32 = node.getattr("lineno")?.extract()?;
        let base = match node.is_instance(&from)? {
            true => Some(base_of(&node, &source.module, is_package)?),
            false => None,
        };
        for alias in node.getattr("names")?.try_iter()? {
            let name: String = alias?.getattr("name")?.extract()?;
            found.push(match &base {
                Some(base) => (line, base.clone(), Some(name)),
                None => (line, name, None),
            });
        }
    }
    Ok(found)
}

/// The module that `from ... import` names, with the dots worked out.
pub(crate) fn base_of(node: &Bound<'_, PyAny>, module: &str, is_package: bool) -> PyResult<String> {
    let level: usize = node.getattr("level")?.extract()?;
    let named: Option<String> = node.getattr("module")?.extract()?;
    if level == 0 {
        return Ok(named.unwrap_or_default());
    }
    let mut parts: Vec<&str> = module.split('.').collect();
    // One dot means the package of the file.
    let up = level - usize::from(is_package);
    parts.truncate(parts.len().saturating_sub(up));
    parts.extend(named.as_deref());
    Ok(parts.join("."))
}
