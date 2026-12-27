//! New imports that cross a border between features, with the rules of the
//! engine itself (`v2_inject::imports`), and imports that the project forbids.

use std::collections::BTreeSet;
use std::path::Path;

use v2_inject::imports::{self, Area, Home, Target};

use super::{BORDER_CORE, BORDER_IMPORT, BORDER_MODELS, FORBIDDEN, Python, added};
use crate::finding::Finding;
use crate::policy::Policy;
use crate::python::Import;

/// The folder of the app that holds a file, from the top of the repository:
/// what stands before `features/` or `core/`, without `services/NAME`.
pub fn app_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    let end = parts.iter().position(|part| matches!(*part, "features" | "core")).unwrap_or(0);
    let end = match end.checked_sub(2).map(|at| parts[at]) {
        Some("services") => end - 2,
        _ => end,
    };
    parts[..end].join("/")
}

/// The features of the repository: the folders of every `features/` that a
/// changed file or the top of the repository has.
pub fn areas(root: &Path, paths: &[String]) -> Vec<Area> {
    let mut names = BTreeSet::new();
    let mut homes = BTreeSet::from([root.to_path_buf()]);
    let services = std::fs::read_dir(root.join("services")).into_iter().flatten().flatten();
    homes.extend(services.map(|entry| entry.path()));
    for path in paths {
        if let Some((before, after)) = path.split_once("features/") {
            homes.insert(root.join(before));
            if let Some((name, _)) = after.split_once('/') {
                names.insert(name.to_owned());
            }
        }
        homes.insert(root.join(app_of(path)));
    }
    for home in homes {
        for entry in std::fs::read_dir(home.join("features")).into_iter().flatten().flatten() {
            if entry.path().is_dir()
                && let Ok(name) = entry.file_name().into_string()
                && !name.starts_with(['.', '_'])
            {
                names.insert(name);
            }
        }
    }
    names
        .into_iter()
        .map(|name| Area { package: format!("features.{name}"), name })
        .collect()
}

/// The module name of a file as its app imports it.
fn module_of(path: &str) -> (String, bool) {
    let mut parts: Vec<&str> = path.trim_end_matches(".py").split('/').collect();
    if let Some(start) = parts.iter().position(|part| matches!(*part, "features" | "core")) {
        parts.drain(..start);
    }
    let package = parts.last() == Some(&"__init__");
    if package {
        parts.pop();
    }
    (parts.join("."), package)
}

fn full(import: &Import, module: &str, package: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if import.level > 0 {
        parts = module.split('.').collect();
        // One dot means the package of the file.
        let up = (import.level as usize).saturating_sub(usize::from(package));
        parts.truncate(parts.len().saturating_sub(up));
    }
    parts.extend([import.module.as_str(), import.member.as_str()]);
    parts.retain(|part| !part.is_empty());
    parts.join(".")
}

/// `apart`: false in the shape `monolith`.
pub fn check(file: &Python, areas: &[Area], apart: bool, policy: &Policy, out: &mut Vec<Finding>) {
    let (module, package) = module_of(&file.path);
    let targets = |imports: &[Import]| -> Vec<(String, u32)> {
        imports.iter().map(|one| (full(one, &module, package), one.line)).collect()
    };
    let (before, after) = (targets(&file.before.imports), targets(&file.after.imports));
    let home = match module.split('.').next() {
        Some("core") => Some(Home::Core),
        _ => imports::holder(areas, &module).map(|own| Home::Feature(own, &module)),
    };
    let mut lines = BTreeSet::new();
    for (name, line) in added(&before, &after, |one| one.0.clone()) {
        let barred = |one: &&String| {
            name.strip_prefix(one.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        };
        if let Some(one) = policy.forbidden_imports.iter().find(barred) {
            out.push(Finding::new(FORBIDDEN, &file.path, *line, format!("imports {one}")));
        }
        let Some(home) = home.as_ref().filter(|_| !file.is_test()) else { continue };
        let Some(broken) = imports::check(areas, home, Target { full: name }, apart) else {
            continue;
        };
        let rule = match broken.code {
            "border.core" => BORDER_CORE,
            "border.models" => BORDER_MODELS,
            _ => BORDER_IMPORT,
        };
        if lines.insert((*line, rule.id)) {
            out.push(Finding::new(rule, &file.path, *line, broken.text));
        }
    }
}
