//! Turns the Cargo version of a module into the PEP 440 version of its wheel.
//! Only `X.Y.Z`, `X.Y.Z-dev` and `X.Y.Z-alpha.N`, `-beta.N`, `-rc.N` are accepted: anything else would make a wheel
//! version that pip sorts differently from what the developer meant.

use crate::manifest::{self, VersionValue};
use std::path::Path;

/// `2.0.0-dev` becomes `2.0.0.dev0`, `2.0.0-beta.1` becomes `2.0.0b1`; `1.2.3` stays.
pub fn to_pep440(cargo: &str) -> Result<String, String> {
    let (core, pre) = match cargo.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (cargo, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let numeric = parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    if !numeric {
        return Err(unsupported(cargo));
    }
    match pre {
        None => Ok(core.to_string()),
        Some("dev") => Ok(format!("{core}.dev0")),
        Some(pre) => {
            let number = |text: &str| !text.is_empty() && !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit());
            let short = |word| match word {
                "alpha" => Some("a"),
                "beta" => Some("b"),
                "rc" => Some("rc"),
                _ => None,
            };
            match pre.split_once('.').map(|(word, n)| (short(word), n)) {
                Some((Some(short), n)) if number(n) => Ok(format!("{core}{short}{n}")),
                _ => Err(unsupported(cargo)),
            }
        }
    }
}

fn unsupported(cargo: &str) -> String {
    format!(
        "version {cargo:?} cannot become a wheel version; use X.Y.Z, X.Y.Z-dev or X.Y.Z-beta.N in Cargo.toml"
    )
}

/// The version of the workspace, from `[workspace.package]` in the root Cargo.toml.
pub fn workspace_version(root_manifest: &Path) -> Result<String, String> {
    manifest::read(root_manifest)?
        .workspace
        .and_then(|w| w.package)
        .and_then(|p| p.version)
        .ok_or_else(|| {
            format!(
                "{} has no [workspace.package] version; set version = \"2.0.0-dev\" there",
                root_manifest.display()
            )
        })
}

/// The wheel version of a module. A module without its own Cargo.toml (a pure
/// Python module such as `db`) uses the workspace version, like one that
/// inherits it.
pub fn module_version(module_dir: &Path, root_manifest: &Path) -> Result<String, String> {
    let own = module_dir.join("Cargo.toml");
    let cargo_version = if own.is_file() {
        let package = manifest::read(&own)?.package;
        match package.and_then(|p| p.version) {
            Some(VersionValue::Plain(version)) => version,
            Some(VersionValue::Inherited { workspace: true }) => {
                workspace_version(root_manifest)?
            }
            Some(VersionValue::Inherited { workspace: false }) => {
                return Err(format!(
                    "{} sets version.workspace = false; write the version as a string instead",
                    own.display()
                ));
            }
            None => {
                return Err(format!(
                    "{} has no [package] version; add version = \"2.0.0-dev\"",
                    own.display()
                ));
            }
        }
    } else {
        workspace_version(root_manifest)?
    };
    to_pep440(&cargo_version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_suffix_becomes_dev0() {
        assert_eq!(to_pep440("2.0.0-dev").as_deref(), Ok("2.0.0.dev0"));
    }

    #[test]
    fn a_test_version_gets_the_short_word() {
        assert_eq!(to_pep440("2.0.0-alpha.2").as_deref(), Ok("2.0.0a2"));
        assert_eq!(to_pep440("2.0.0-beta.1").as_deref(), Ok("2.0.0b1"));
        assert_eq!(to_pep440("2.0.0-rc.10").as_deref(), Ok("2.0.0rc10"));
    }

    #[test]
    fn plain_release_stays() {
        assert_eq!(to_pep440("1.2.3").as_deref(), Ok("1.2.3"));
    }

    #[test]
    fn other_forms_are_refused() {
        for bad in ["2.0", "2.0.0-beta", "2.0.0-beta.0", "2.0.0-beta.01", "2.0.0-beta.1.2", "2.0.0-gamma.1", "2.0.0-dev-1", "2.0.0+build", "v2.0.0", "2.0.0-"] {
            assert!(to_pep440(bad).is_err(), "{bad} must be refused");
        }
    }
}
