//! The files that differ from a commit, with both sides of each.

use std::io;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::git;

/// Larger files are only hashed; the rules say that they did not read them.
pub const MOST_READ: usize = 256 * 1024;
const MOST_FILES: usize = 2_000;
const MOST_HASHED: u64 = 64 * 1024 * 1024;

const LINK: u32 = 0o120000;
const SUBMODULE: u32 = 0o160000;

/// One side of a file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Side {
    /// The mode as git writes it, such as 0o100644.
    pub mode: u32,
    pub hash: String,
    /// None when the file is too large to read.
    pub bytes: Option<Vec<u8>>,
}

impl Side {
    pub fn of(mode: u32, bytes: Vec<u8>) -> Self {
        let hash = hex(&Sha256::digest(&bytes));
        let bytes = (bytes.len() <= MOST_READ).then_some(bytes);
        Self { mode, hash, bytes }
    }

    pub fn is_link(&self) -> bool {
        self.mode == LINK
    }

    /// The text of a regular file that was read.
    pub fn text(&self) -> Option<&str> {
        match self.is_link() {
            true => None,
            false => std::str::from_utf8(self.bytes.as_deref()?).ok(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// From the top of the repository, with `/`.
    pub path: String,
    pub before: Option<Side>,
    pub after: Option<Side>,
}

impl FileChange {
    pub fn text_before(&self) -> &str {
        self.before.as_ref().and_then(Side::text).unwrap_or("")
    }

    pub fn text_after(&self) -> &str {
        self.after.as_ref().and_then(Side::text).unwrap_or("")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Change {
    pub base: String,
    /// What the next commit holds, not the files on disk.
    pub staged: bool,
    /// Sorted by path.
    pub files: Vec<FileChange>,
    /// Paths that git was told not to look at.
    pub hidden: Vec<String>,
}

/// `staged`: what the next commit holds. Otherwise the files on disk, with the
/// new files that git does not ignore.
pub fn read(root: &Path, base: &str, staged: bool) -> io::Result<Change> {
    let mut args = vec![
        "diff", "--raw", "-z", "--no-renames", "--no-abbrev", "--no-ext-diff", "--no-textconv",
        "--ignore-submodules=none",
    ];
    if staged {
        args.push("--cached");
    }
    args.extend([base, "--"]);
    let listed = git::run(root, &args)?;
    let mut fields = listed.split(|byte| *byte == 0);
    let mut files = Vec::new();
    while let (Some(head), Some(path)) = (fields.next(), fields.next()) {
        let head = String::from_utf8_lossy(head).into_owned();
        let mut words = head.trim_start_matches(':').split(' ');
        let mut mode = || words.next().and_then(|m| u32::from_str_radix(m, 8).ok()).unwrap_or(0);
        let (old_mode, new_mode) = (mode(), mode());
        let (old, new) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let path = name(path)?;
        let before = match old_mode {
            0 => None,
            _ => Some(blob(root, old_mode, old)?),
        };
        let after = match (new_mode, staged) {
            (0, _) => None,
            (_, true) => Some(blob(root, new_mode, new)?),
            (_, false) => on_disk(root, &path)?,
        };
        files.push(FileChange { path, before, after });
    }
    if !staged {
        let new = git::run(root, &["ls-files", "-z", "--others", "--exclude-standard"])?;
        for path in new.split(|byte| *byte == 0).filter(|path| !path.is_empty()) {
            let path = name(path)?;
            let after = on_disk(root, &path)?;
            files.push(FileChange { path, before: None, after });
        }
    }
    files.retain(|file| file.before != file.after);
    if files.len() > MOST_FILES {
        return Err(io::Error::other(format!(
            "the change has over {MOST_FILES} files. Commit a part, or add build folders to .gitignore"
        )));
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Change { base: base.to_owned(), staged, files, hidden: git::hidden(root)? })
}

fn name(path: &[u8]) -> io::Result<String> {
    String::from_utf8(path.to_vec())
        .map_err(|_| io::Error::other("a file name is not UTF-8. Rename it"))
}

fn blob(root: &Path, mode: u32, id: &str) -> io::Result<Side> {
    // A submodule is a commit id, not a blob.
    if mode == SUBMODULE {
        return Ok(Side { mode, hash: id.to_owned(), bytes: None });
    }
    Ok(Side::of(mode, git::run(root, &["cat-file", "blob", id])?))
}

/// A file on disk. A link is read as the text it points to, never followed.
fn on_disk(root: &Path, path: &str) -> io::Result<Option<Side>> {
    let full = root.join(path);
    let info = match std::fs::symlink_metadata(&full) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if info.is_symlink() {
        let target = std::fs::read_link(&full)?;
        return Ok(Some(Side::of(LINK, target.to_string_lossy().into_owned().into_bytes())));
    }
    if info.is_dir() {
        // A submodule: its commit says what it holds.
        let id = git::commit(&full, None)?;
        return Ok(Some(Side { mode: SUBMODULE, hash: id, bytes: None }));
    }
    if info.len() > MOST_HASHED {
        return Err(io::Error::other(format!("{path} is over 64 MiB. Keep it out of Git")));
    }
    #[cfg(unix)]
    let executable = std::os::unix::fs::PermissionsExt::mode(&info.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let executable = false;
    let mode = if executable { 0o100755 } else { 0o100644 };
    Ok(Some(Side::of(mode, std::fs::read(&full)?)))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// One number for exactly this change: where, from which commit, under which
/// rules and task, and every file with both sides.
pub fn digest(root: &Path, change: &Change, extra: &[&str]) -> String {
    let mut all = Sha256::new();
    let mut part = |bytes: &[u8]| {
        all.update((bytes.len() as u64).to_le_bytes());
        all.update(bytes);
    };
    part(root.as_os_str().as_encoded_bytes());
    part(change.base.as_bytes());
    for text in extra {
        part(text.as_bytes());
    }
    for file in &change.files {
        part(file.path.as_bytes());
        for side in [&file.before, &file.after] {
            match side {
                Some(side) => part(format!("{:o} {}", side.mode, side.hash).as_bytes()),
                None => part(b"-"),
            }
        }
    }
    for path in &change.hidden {
        part(path.as_bytes());
    }
    hex(&all.finalize())
}
