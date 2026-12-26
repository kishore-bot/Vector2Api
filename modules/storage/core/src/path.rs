//! Paths of the client, and the keys the backends get. A `Key` can only be made
//! here, so a backend always receives a path that has passed every check.
//!
//! Names are kept to letters, digits, `_`, `-` and `.`, the same as 1.0.0. Names
//! that differ only in case are different names here; on a case-insensitive disk
//! they would be one file, but only inside one tenant (the tenant folder is
//! lower-case hex, so tenants never share a folder). Windows reserved names and
//! names ending in a dot are refused, so the same code is safe on any disk.

use std::iter;

use sha2::{Digest, Sha256};
use v2_sdk::Error;

use crate::error::invalid;
use crate::hex;

/// The longest path the client may send, in bytes.
pub const MAX_PATH: usize = 512;
/// The longest name of one folder or file.
const MAX_NAME: usize = 128;

/// The folder of a tenant under the storage root: the SHA-256 of its name, in hex.
/// A tenant name with odd characters or a great length never reaches the disk.
pub fn tenant_folder(tenant: &str) -> String {
    hex::encode(&Sha256::digest(tenant.as_bytes()))
}

/// The names of a client path, such as `farms/cow.jpg`. Refuses absolute paths,
/// `..`, `.`, hidden names, empty parts, `\`, `:`, control characters and
/// reserved Windows names.
pub fn segments(path: &str) -> Result<Vec<&str>, Error> {
    if path.is_empty() || path.len() > MAX_PATH {
        return Err(invalid(format!("the file path needs 1 to {MAX_PATH} bytes")));
    }
    let bad_char = path.bytes().any(|b| b == b'\\' || b == b':' || b < 0x20 || b == 0x7f);
    if path.starts_with('/') || bad_char {
        return Err(invalid("the file path must be relative, use / between folders, and hold no \\, :, or control character"));
    }
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts {
        if !name_ok(part) {
            return Err(invalid(format!(
                "the file name {part:?} is not allowed. Use letters, digits, _, - and . (not first, not last)"
            )));
        }
    }
    Ok(parts)
}

/// One folder or file name: 1 to 128 bytes, a letter, digit or `_` first, then
/// letters, digits, `_`, `-` or `.`. No trailing dot and no reserved Windows name.
fn name_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((first, rest)) = bytes.split_first() else {
        return false;
    };
    let first_ok = first.is_ascii_alphanumeric() || *first == b'_';
    let rest_ok = rest.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    first_ok && rest_ok && name.len() <= MAX_NAME && !name.ends_with('.') && !reserved(name)
}

/// `CON`, `NUL`, `COM1`, `LPT9` and the like, with or without an extension, in any case.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let port = stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (port && stem.as_bytes()[3].is_ascii_digit())
}

/// Where a file lives on the disk of one storage entry: the tenant folder, then
/// the names of the folders and the file. The names are already checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    folder: String,
    names: Vec<String>,
}

impl Key {
    /// The key of a file of `tenant`, at `path` (checked by `segments`).
    pub fn file(tenant: &str, path: &str) -> Result<Self, Error> {
        let names = segments(path)?.into_iter().map(str::to_owned).collect();
        Ok(Self { folder: tenant_folder(tenant), names })
    }

    /// The key of a folder of `tenant`. An empty `path` is the tenant folder itself.
    pub fn within(tenant: &str, path: &str) -> Result<Self, Error> {
        if path.is_empty() {
            return Ok(Self { folder: tenant_folder(tenant), names: Vec::new() });
        }
        Self::file(tenant, path)
    }

    /// The key of a file whose tenant folder is already known, such as a read
    /// link, which carries the folder in its text. `folder` must be 64 hex digits.
    pub fn in_folder(folder: &str, path: &str) -> Result<Self, Error> {
        let names: Vec<String> = segments(path)?.into_iter().map(str::to_owned).collect();
        Ok(Self { folder: folder.to_owned(), names })
    }

    /// The key of a file found by a listing. Every name is checked again, so a
    /// name that the disk holds but the rules refuse is skipped by the caller.
    pub fn listed(folder: &str, names: Vec<String>) -> Option<Self> {
        if names.iter().all(|name| name_ok(name)) {
            Some(Self { folder: folder.to_owned(), names })
        } else {
            None
        }
    }

    /// The tenant folder: the first level of the key.
    pub fn tenant_folder(&self) -> &str {
        &self.folder
    }

    /// The names below the tenant folder, the last one being the file.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Every level of the key, the tenant folder first. Backends join or walk them.
    pub fn levels(&self) -> impl Iterator<Item = &str> {
        iter::once(self.folder.as_str()).chain(self.names.iter().map(String::as_str))
    }

    /// The path as the client sees it, without the tenant folder: `farms/cow.jpg`.
    pub fn path(&self) -> String {
        self.names.join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_paths_pass_and_bad_ones_are_refused() {
        assert_eq!(segments("farms/cow.jpg").unwrap(), vec!["farms", "cow.jpg"]);
        for bad in ["", "/etc", "../x", "a/../b", "./a", ".hidden", "a//b", "a/", "a\\b", "c:x", "a b", "CON", "lpt1.txt", "x.", "é"] {
            assert!(segments(bad).is_err(), "{bad:?} must be refused");
        }
        assert!(segments(&"a".repeat(MAX_PATH + 1)).is_err());
    }

    #[test]
    fn a_key_starts_with_the_hashed_tenant() {
        let key = Key::file("acme", "a/b.txt").unwrap();
        assert_eq!(key.tenant_folder(), tenant_folder("acme"));
        assert_eq!(key.tenant_folder().len(), 64);
        assert_eq!(key.path(), "a/b.txt");
        assert!(Key::listed(key.tenant_folder(), vec!["..".into()]).is_none());
    }
}
