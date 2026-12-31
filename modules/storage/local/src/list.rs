//! Listing the files below a folder. Each folder is opened again from the root
//! when it is visited, so no descriptor waits in a queue. The walk stops at a
//! depth and a count of entries, and hidden names and links are skipped. A file
//! deeper than the walk goes is refused when it is written. A temporary file of an
//! upload that was not written to for a day is removed on the way.

use std::path::Path;
use std::time::Duration;

use v2_sdk::Error;
use v2_storage::error::invalid;
use v2_storage::Key;

use crate::dirs::{self, Entry};

/// How many folders deep the walk goes, the tenant's folder among them.
const MAX_DEPTH: usize = 32;
/// After this a temporary file has no upload any more: a live one is written to.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);

/// Refuses a file that the walk would not reach: it would be stored and read, but
/// not listed, and the quota would not count it.
pub fn check_depth(folders: usize) -> Result<(), Error> {
    if folders > MAX_DEPTH {
        return Err(invalid(format!("the path has more than {} folders. Use a flatter path", MAX_DEPTH - 1)));
    }
    Ok(())
}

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
            } else if kind == Entry::Upload {
                // A failure to remove it does not fail the listing.
                if dirs::older(&dir, name, STALE).unwrap_or(false) {
                    let _ = dirs::remove(&dir, name);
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
