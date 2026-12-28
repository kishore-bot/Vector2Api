//! Listing the files below a folder. Each folder is opened again from the root
//! when it is visited, so no descriptor waits in a queue. The walk stops at a
//! depth and a count of entries, and hidden names and links are skipped.

use std::path::Path;

use v2_sdk::Error;
use v2_storage::error::invalid;
use v2_storage::Key;

use crate::dirs::{self, Entry};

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
        for entry in dirs::entries(&dir)? {
            let Some((name, kind)) = entry? else {
                continue;
            };
            let name = name.as_str();
            seen += 1;
            if seen > limit.saturating_mul(4).saturating_add(1000) {
                return Err(invalid("a folder holds too many entries. List it in parts"));
            }
            if kind == Entry::Folder {
                if levels.len() < MAX_DEPTH {
                    let mut deeper = levels.clone();
                    deeper.push(name.to_owned());
                    stack.push(deeper);
                }
            } else if kind == Entry::File {
                if found.len() >= limit {
                    return Err(invalid(format!("a folder holds more than {limit} files. List it in parts")));
                }
                let names: Vec<String> = levels[1..].iter().cloned().chain(std::iter::once(name.to_owned())).collect();
                if let Some(key) = Key::listed(&levels[0], names) {
                    // A file removed since it was read has no size and is left out.
                    if let Some(size) = dirs::file_size(&dir, name)? {
                        found.push((key, size));
                    }
                }
            }
        }
    }
    Ok(found)
}
