//! Listing the files below a folder. Each folder is opened again from the root
//! when it is visited, so no descriptor waits in a queue. The walk stops at a
//! depth and a count of entries, and hidden names and links are skipped.

use std::path::Path;

use rustix::fs::{AtFlags, FileType, statat};
use v2_sdk::Error;
use v2_storage::error::invalid;
use v2_storage::Key;

use crate::dirs::{self, disk};

/// How deep the walk goes below the folder.
const MAX_DEPTH: usize = 32;

/// Every file below `base` with its size, at most `limit`. More than `limit` is
/// `E_VALIDATION`.
pub fn files(root: &Path, base: &Key, limit: usize) -> Result<Vec<(Key, u64)>, Error> {
    let start: Vec<String> = base.levels().map(str::to_owned).collect();
    let mut found: Vec<(Key, u64)> = Vec::new();
    let mut stack: Vec<Vec<String>> = vec![start];
    // Entries looked at, so a folder with a huge number of hidden names cannot stall the walk.
    let mut seen = 0usize;
    while let Some(levels) = stack.pop() {
        let refs: Vec<&str> = levels.iter().map(String::as_str).collect();
        let Some(dir) = dirs::folder(root, &refs, false)? else {
            continue;
        };
        let entries = rustix::fs::Dir::read_from(&*dir).map_err(disk)?;
        for entry in entries {
            let entry = entry.map_err(disk)?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if name == "." || name == ".." || name.starts_with('.') {
                continue;
            }
            seen += 1;
            if seen > limit.saturating_mul(4).saturating_add(1000) {
                return Err(invalid("a folder holds too many entries. List it in parts"));
            }
            let kind = match entry.file_type() {
                FileType::Unknown => statat(&*dir, name, AtFlags::SYMLINK_NOFOLLOW)
                    .map(|stat| FileType::from_raw_mode(stat.st_mode))
                    .map_err(disk)?,
                known => known,
            };
            if kind.is_dir() {
                if levels.len() < MAX_DEPTH {
                    let mut deeper = levels.clone();
                    deeper.push(name.to_owned());
                    stack.push(deeper);
                }
            } else if kind.is_file() {
                if found.len() >= limit {
                    return Err(invalid(format!("a folder holds more than {limit} files. List it in parts")));
                }
                let names: Vec<String> = levels[1..].iter().cloned().chain(std::iter::once(name.to_owned())).collect();
                if let Some(key) = Key::listed(&levels[0], names) {
                    // A file removed since it was read has no size and is left out.
                    match statat(&*dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(stat) => found.push((key, u64::try_from(stat.st_size).unwrap_or(0))),
                        Err(rustix::io::Errno::NOENT) => {}
                        Err(error) => return Err(disk(error)),
                    }
                }
            }
        }
    }
    Ok(found)
}
