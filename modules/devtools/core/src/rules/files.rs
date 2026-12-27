//! Rules about which files changed: migrations, the files of the guard and of
//! the agents, links, and new packages.

use std::collections::BTreeSet;

use super::{
    AGENT_TEXT, DEPENDENCY, GUARD_FILE, HIDDEN, LINK, MIGRATION, TEST_CONFIG, UNREAD_SETTING,
};
use crate::change::{Change, FileChange};
use crate::finding::{Finding, Rule};
use crate::policy::Policy;

/// Path, or folder when it ends with `/`: what says how a change is checked.
const GUARD_FILES: [&str; 10] = [
    "vector.guard.toml", ".mcp.json", ".claude/settings.json", ".claude/settings.local.json",
    ".claude/hooks/", ".codex/", ".github/hooks/", ".githooks/", ".pre-commit-config.yaml",
    ".gitattributes",
];
const AGENT_TEXTS: [&str; 4] =
    ["AGENTS.md", "CLAUDE.md", ".github/copilot-instructions.md", ".gitignore"];

fn is(path: &str, one: &str) -> bool {
    match one.ends_with('/') {
        true => path.starts_with(one) || path.contains(&format!("/{one}")),
        false => path == one || path.ends_with(&format!("/{one}")),
    }
}

fn migration(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let numbered = name.split_once('_').is_some_and(|(n, _)| {
        !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit())
    });
    numbered && path.split('/').any(|part| part == "migrations")
}

pub fn check(change: &Change, policy: &Policy, out: &mut Vec<Finding>) {
    for path in &change.hidden {
        out.push(Finding::new(HIDDEN, path, 0, "git is told not to show changes of this file"));
    }
    for file in &change.files {
        let path = &file.path;
        let mut push = |rule: Rule, text: &str| out.push(Finding::new(rule, path, 0, text));
        if migration(path) && file.before.is_some() {
            push(MIGRATION, "a migration of the base commit is changed or deleted. A database may have run it");
        }
        if GUARD_FILES.iter().any(|one| is(path, one)) {
            push(GUARD_FILE, "a file of the guard, of a hook or of an agent's settings changed");
        } else if AGENT_TEXTS.iter().any(|one| is(path, one)) {
            push(AGENT_TEXT, "a file that agents and git follow changed");
        }
        if file.after.as_ref().is_some_and(|side| side.is_link()) {
            push(LINK, "a link is added or changed. Its target is not checked");
        }
        dependencies(file, policy, out);
    }
}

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
        }
    }
    Some(out)
}

/// A table under `[tool]` of pyproject.toml.
fn tool(text: &str, name: &str) -> Option<toml::Value> {
    let table: toml::Table = text.parse().ok()?;
    table.get("tool")?.get(name).cloned()
}

fn dependencies(file: &FileChange, policy: &Policy, out: &mut Vec<Finding>) {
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
    if name == "pyproject.toml" {
        let (before, after) = (file.text_before(), file.text_after());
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
