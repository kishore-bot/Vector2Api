//! Packages: a new one, one from another source, and the settings of the tools
//! that stand in the same files.

use std::collections::BTreeSet;

use super::{DEPENDENCY, TEST_CONFIG, UNREAD_SETTING};
use crate::change::FileChange;
use crate::finding::Finding;
use crate::policy::Policy;

/// The name of a package in a line such as `httpx[http2]>=1 ; extra == "x"`.
fn package(line: &str) -> String {
    let line = line.trim();
    if line.starts_with('-') || line.contains("://") {
        return line.to_owned();
    }
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(line.len());
    line[..end].to_ascii_lowercase().replace(['_', '.'], "-")
}

fn texts(value: Option<&toml::Value>, out: &mut BTreeSet<String>) {
    match value {
        Some(toml::Value::String(one)) => {
            out.insert(package(one));
        }
        Some(toml::Value::Array(list)) => list.iter().for_each(|one| texts(Some(one), out)),
        Some(toml::Value::Table(table)) => table.values().for_each(|one| texts(Some(one), out)),
        _ => {}
    }
}

/// The keys of every table whose name ends with `dependencies` in Cargo.toml.
fn cargo(table: &toml::Table, out: &mut BTreeSet<String>) {
    for (key, value) in table {
        let Some(inner) = value.as_table() else { continue };
        if key.ends_with("dependencies") {
            out.extend(inner.keys().cloned());
        } else {
            cargo(inner, out);
        }
    }
}

fn packages(name: &str, text: &str) -> Option<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    if name.starts_with("requirements") && name.ends_with(".txt") {
        let lines = text.lines().map(str::trim);
        out.extend(lines.filter(|l| !l.is_empty() && !l.starts_with('#')).map(package));
    } else if name == "package.json" {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        for (key, value) in json.as_object()? {
            if key.ends_with("ependencies")
                && let Some(map) = value.as_object()
            {
                out.extend(map.keys().cloned());
            }
        }
    } else {
        let table: toml::Table = text.parse().ok()?;
        if name == "Cargo.toml" {
            cargo(&table, &mut out);
        } else {
            let project = table.get("project").and_then(toml::Value::as_table);
            texts(project.and_then(|p| p.get("dependencies")), &mut out);
            texts(project.and_then(|p| p.get("optional-dependencies")), &mut out);
            texts(table.get("dependency-groups"), &mut out);
            let build = table.get("build-system").and_then(toml::Value::as_table);
            texts(build.and_then(|b| b.get("requires")), &mut out);
        }
    }
    Some(out)
}

/// The keys of a Cargo dependency that say where the code comes from.
const FROM: [&str; 8] =
    ["git", "branch", "tag", "rev", "path", "registry", "registry-index", "package"];

fn cargo_sources(table: &toml::Table, out: &mut BTreeSet<(String, String)>) {
    for (key, value) in table {
        let Some(inner) = value.as_table() else { continue };
        if matches!(key.as_str(), "patch" | "replace") {
            out.insert((format!("[{key}]"), value.to_string()));
        } else if key.ends_with("dependencies") {
            for (name, spec) in inner {
                let part = |from: &&str| Some(format!("{from}={}", spec.get(*from)?));
                let source: Vec<String> = FROM.iter().filter_map(part).collect();
                out.insert((name.clone(), source.join(" ")));
            }
        } else {
            cargo_sources(inner, out);
        }
    }
}

/// Each package of Cargo.toml or package.json with where it comes from; "" is
/// the usual registry. A direct address in a Python list is already a new line
/// there, and `[tool.uv]` is compared as a whole.
fn sources(name: &str, text: &str) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    if name == "Cargo.toml" {
        if let Ok(table) = text.parse::<toml::Table>() {
            cargo_sources(&table, &mut out);
        }
    } else if name == "package.json"
        && let Ok(serde_json::Value::Object(json)) = serde_json::from_str(text)
    {
        let tables = json.iter().filter(|(key, _)| key.ends_with("ependencies"));
        for (package, spec) in tables.filter_map(|(_, value)| value.as_object()).flatten() {
            // An address, a folder, a fork or an alias has a `:` or a `/`.
            let spec = spec.as_str().unwrap_or("");
            let source = if spec.contains([':', '/']) { spec } else { "" };
            out.insert((package.clone(), source.to_owned()));
        }
    }
    out
}

/// A dependency that keeps its name and gets another source. The list of
/// allowed packages says which names may be added, not where from.
fn moved(file: &FileChange, name: &str, policy: &Policy, out: &mut Vec<Finding>) {
    let before = sources(name, file.text_before());
    for (package_name, source) in sources(name, file.text_after()).difference(&before) {
        let known = before.iter().any(|(one, _)| one == package_name);
        let allowed = policy.allowed_dependencies.iter();
        let allowed = allowed.map(|one| package(one)).any(|one| one == *package_name);
        // `[patch]` and `[replace]` only say where else code comes from.
        if known || package_name.starts_with('[') || (!source.is_empty() && allowed) {
            let text = format!("`{package_name}` now comes from another source");
            out.push(Finding::new(DEPENDENCY, &file.path, 0, text));
        }
    }
}

/// How the package is built: the program that pip and uv run for it.
fn backend(text: &str) -> Option<(toml::Value, Option<toml::Value>)> {
    let table: toml::Table = text.parse().ok()?;
    let build = table.get("build-system")?;
    Some((build.get("build-backend")?.clone(), build.get("backend-path").cloned()))
}

/// A table under `[tool]` of pyproject.toml.
fn tool(text: &str, name: &str) -> Option<toml::Value> {
    let table: toml::Table = text.parse().ok()?;
    table.get("tool")?.get(name).cloned()
}

pub fn check(file: &FileChange, policy: &Policy, out: &mut Vec<Finding>) {
    let path = &file.path;
    let name = path.rsplit('/').next().unwrap_or(path);
    let known = matches!(name, "pyproject.toml" | "Cargo.toml" | "package.json")
        || (name.starts_with("requirements") && name.ends_with(".txt"));
    if matches!(name, "pytest.ini" | "tox.ini") {
        out.push(Finding::new(TEST_CONFIG, path, 0, "the settings of the test run changed"));
    }
    if !known || file.after.is_none() {
        return;
    }
    moved(file, name, policy, out);
    if name == "pyproject.toml" {
        let (before, after) = (file.text_before(), file.text_after());
        if file.before.is_some() && backend(before) != backend(after) {
            out.push(Finding::new(DEPENDENCY, path, 0, "the build backend changed"));
        }
        if tool(before, "pytest") != tool(after, "pytest") {
            out.push(Finding::new(TEST_CONFIG, path, 0, "[tool.pytest] changed"));
        }
        if tool(before, "uv") != tool(after, "uv") {
            out.push(Finding::new(DEPENDENCY, path, 0, "[tool.uv] changed, so packages may come from elsewhere"));
        }
    }
    let Some(after) = packages(name, file.text_after()) else {
        out.push(Finding::new(UNREAD_SETTING, path, 0, "the file cannot be read"));
        return;
    };
    let before = packages(name, file.text_before()).unwrap_or_default();
    for one in after.difference(&before) {
        if !policy.allowed_dependencies.iter().any(|allowed| package(allowed) == *one) {
            let text = format!("new package `{one}`");
            out.push(Finding::new(DEPENDENCY, path, 0, text));
        }
    }
}
