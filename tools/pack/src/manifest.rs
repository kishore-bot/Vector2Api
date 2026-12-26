//! The parts of a Cargo.toml that the packer reads: the package name and version,
//! the library kind, and the workspace version that `version.workspace = true` uses.
//! Other keys are ignored on purpose, so any valid Cargo.toml can be read.

use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub package: Option<Package>,
    pub lib: Option<Lib>,
    pub workspace: Option<Workspace>,
}

#[derive(Debug, Deserialize)]
pub struct Package {
    pub name: Option<String>,
    pub version: Option<VersionValue>,
}

/// `version = "2.0.0-dev"` or `version.workspace = true`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum VersionValue {
    Plain(String),
    Inherited { workspace: bool },
}

#[derive(Debug, Deserialize)]
pub struct Lib {
    pub name: Option<String>,
    #[serde(rename = "crate-type", default)]
    pub crate_type: Vec<String>,
}

impl Lib {
    /// True when Cargo builds a C-compatible shared library, the kind a module ships.
    pub fn is_cdylib(&self) -> bool {
        self.crate_type.iter().any(|kind| kind == "cdylib")
    }
}

#[derive(Debug, Deserialize)]
pub struct Workspace {
    pub package: Option<WorkspacePackage>,
}

#[derive(Debug, Deserialize)]
pub struct WorkspacePackage {
    pub version: Option<String>,
}

/// Reads and parses one Cargo.toml. The error names the file so it can be fixed.
pub fn read(path: &Path) -> Result<Manifest, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    toml::from_str(&text).map_err(|e| format!("{} is not a valid Cargo.toml: {e}", path.display()))
}
