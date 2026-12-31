//! Read and replace regular Markdown files under the project's decision folder.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub(super) const FOLDER: &str = "docs/decisions";
pub(super) const MOST_FILES: usize = 1_000;
pub(super) const MOST_BYTES: u64 = 16 * 1024;

/// Check each directory independently so a link never supplies the decision folder.
pub(super) fn folder(root: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    let root = if create && !root.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "the project folder does not exist"));
    } else {
        root.canonicalize()?
    };
    let mut current = root.clone();
    for part in ["docs", "decisions"] {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() && !metadata.is_symlink() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                match fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
            Ok(_) => return Err(io::Error::other("docs and docs/decisions must be regular directories")),
        }
        if !current.canonicalize()?.starts_with(&root) || fs::symlink_metadata(&current)?.is_symlink() {
            return Err(io::Error::other("docs and docs/decisions must be regular directories"));
        }
    }
    Ok(Some(current))
}

pub(super) fn files(folder: &Path) -> io::Result<Vec<(u32, PathBuf)>> {
    let mut found = Vec::new();
    // Count every entry, so unrelated names cannot make the scan unbounded.
    for (index, entry) in fs::read_dir(folder)?.enumerate() {
        if index >= MOST_FILES {
            return Err(io::Error::other("keep at most 1000 entries in docs/decisions"));
        }
        let entry = entry?;
        let name = entry.file_name();
        let Some((id, slug)) = name.to_str().and_then(|name| name.strip_suffix(".md")).and_then(|name| name.split_once('-')) else {
            continue;
        };
        let Some(id) = parse_id(id) else { continue };
        if slug.is_empty() || !slug.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-') {
            continue;
        }
        found.push((id, entry.path()));
    }
    found.sort();
    Ok(found)
}

pub(super) fn parse_id(text: &str) -> Option<u32> {
    if text.len() != 4 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|number| *number != 0)
}

pub(super) fn read(path: &Path) -> io::Result<String> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.len() > MOST_BYTES {
        return Err(io::Error::other("a decision must be a regular Markdown file up to 16 KiB"));
    }
    let mut text = String::new();
    File::open(path)?.take(MOST_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MOST_BYTES {
        return Err(io::Error::other("a decision is longer than 16 KiB"));
    }
    Ok(text.replace("\r\n", "\n"))
}

/// Concurrent callers share the sequence of decision numbers and confirmation updates.
/// The file stands in `.vector`, which is never committed.
pub(super) fn lock(root: &Path) -> io::Result<File> {
    let hidden = root.canonicalize()?.join(".vector");
    // Private from the first moment: pulse refuses a `.vector` that others write.
    let mut make = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    match make.create(&hidden) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ if fs::symlink_metadata(&hidden)?.is_dir() => {}
        _ => return Err(io::Error::other(".vector must be a regular directory")),
    }
    let path = hidden.join("decisions.lock");
    if fs::symlink_metadata(&path).is_ok_and(|info| !info.is_file()) {
        return Err(io::Error::other("the decision lock must be a regular file"));
    }
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(file)
}

pub(super) fn save(folder: &Path, path: &Path, text: &str, replace: bool) -> io::Result<()> {
    if text.len() as u64 > MOST_BYTES {
        return Err(io::Error::other("a decision is longer than 16 KiB"));
    }
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::MetadataExt;

    /// Pulse and the profiler refuse a `.vector` that others may write.
    #[test]
    fn the_lock_makes_a_private_folder() {
        let root = tempfile::tempdir().expect("a folder");
        let _held = super::lock(root.path()).expect("locked");
        let mode = std::fs::metadata(root.path().join(".vector")).expect("made").mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
}
