//! Finds the repo root: the first folder above the current one whose Cargo.toml
//! declares a `[workspace]`.

use crate::manifest;
use std::path::{Path, PathBuf};

pub fn find_root(start: &Path) -> Result<PathBuf, String> {
    for dir in start.ancestors() {
        let manifest_path = dir.join("Cargo.toml");
        if manifest_path.is_file() && manifest::read(&manifest_path)?.workspace.is_some() {
            return Ok(dir.to_path_buf());
        }
    }
    Err(format!(
        "no repo root found above {}; run v2-pack from inside the Vector2API repo",
        start.display()
    ))
}
