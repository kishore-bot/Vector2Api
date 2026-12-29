//! Rules about which files changed: migrations, the files of the guard and of
//! the agents, links, and new packages.

use super::{AGENT_TEXT, GUARD_FILE, HIDDEN, LINK, MIGRATION, packages};
use crate::change::Change;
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
        packages::check(file, policy, out);
    }
}
