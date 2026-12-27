//! `vector.guard.toml`, the own rules of a project. It is read from the commit
//! that a change is compared with: the start of a running task for `check`,
//! `HEAD` for the staged change of the gate. So a change cannot bring the rules
//! that judge it.

use std::path::Path;

use serde::Deserialize;

use crate::git;

pub const FILE: &str = "vector.guard.toml";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Policy {
    /// Modules that no file may import, such as `requests`.
    pub forbidden_imports: Vec<String>,
    /// Packages that may be added without a grant.
    pub allowed_dependencies: Vec<String>,
    /// Folders with made-up values, not checked for secrets by name.
    pub example_folders: Vec<String>,
}

pub fn parse(text: &str) -> Result<Policy, String> {
    toml::from_str(text).map_err(|error| {
        format!(
            "{FILE}: {}. Use only forbidden_imports, allowed_dependencies and example_folders, \
             each a list of texts",
            error.message()
        )
    })
}

/// The rules as they were in `base`, and their text. Without the file the
/// lists are empty.
pub fn of(root: &Path, base: &str) -> (Policy, String, Option<String>) {
    let text = git::file_of(root, base, FILE)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    match parse(&text) {
        Ok(policy) => (policy, text, None),
        Err(error) => (Policy::default(), text, Some(error)),
    }
}
