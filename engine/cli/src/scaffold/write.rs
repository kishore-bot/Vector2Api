//! Writes new files. Nothing that is there is overwritten, and no link is
//! followed out of the folder: a path with a link in it is refused.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// What is at `path`, without following a link. `None`: nothing.
fn kind(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_symlink() => Err(format!(
            "{} is a link. Nothing is written through links",
            path.display()
        )),
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// Whether there is a file at `path`. A link or a folder there is an error.
pub(super) fn is_file(path: &Path) -> Result<bool, String> {
    match kind(path)? {
        None => Ok(false),
        Some(found) if found.is_file() => Ok(true),
        Some(_) => Err(format!("{} is not a file", path.display())),
    }
}

/// Whether there is a folder at `path`. A link or a file there is an error.
pub(super) fn is_folder(path: &Path) -> Result<bool, String> {
    match kind(path)? {
        None => Ok(false),
        Some(found) if found.is_dir() => Ok(true),
        Some(_) => Err(format!("{} is not a folder", path.display())),
    }
}

/// The folder of a new app must not be there, or be empty.
pub(super) fn check_empty(folder: &Path) -> Result<(), String> {
    if !is_folder(folder)? {
        return Ok(());
    }
    let mut entries = fs::read_dir(folder)
        .map_err(|error| format!("cannot read {}: {error}", folder.display()))?;
    match entries.next() {
        None => Ok(()),
        Some(_) => Err(format!(
            "{} is not empty. Nothing was changed",
            folder.display()
        )),
    }
}

/// Writes each `(path, text)` under `root`. Every file must be new. Gives the
/// paths that were written; on a failure the error names them.
pub(super) fn create(root: &Path, files: &[(String, String)]) -> Result<Vec<String>, String> {
    for (path, _) in files {
        check_new(root, path)?;
    }
    let mut made = Vec::with_capacity(files.len());
    for (path, text) in files {
        if let Err(error) = create_one(root, path, text) {
            let done = if made.is_empty() {
                "no file was written".to_owned()
            } else {
                format!("already written: {}", made.join(", "))
            };
            let rest: Vec<&str> = files[made.len()..].iter().map(|(path, _)| path.as_str()).collect();
            return Err(format!(
                "{error}. In {}: {done}. Not written: {}",
                root.display(),
                rest.join(", ")
            ));
        }
        made.push(path.clone());
    }
    Ok(made)
}

fn check_new(root: &Path, path: &str) -> Result<(), String> {
    let mut at = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        at.push(part);
        if parts.peek().is_some() {
            is_folder(&at)?;
        } else if kind(&at)?.is_some() {
            return Err(format!("{} is already there. Nothing was changed", at.display()));
        }
    }
    Ok(())
}

fn create_one(root: &Path, path: &str, text: &str) -> Result<(), String> {
    let mut at: PathBuf = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        at.push(part);
        if parts.peek().is_some() && !is_folder(&at)? {
            fs::create_dir(&at).map_err(|error| format!("cannot make {}: {error}", at.display()))?;
        }
    }
    // `create_new` refuses a file or a link that appeared since the check.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&at)
        .map_err(|error| format!("cannot make {}: {error}", at.display()))?;
    file.write_all(text.as_bytes())
        .map_err(|error| format!("cannot write {}: {error}", at.display()))
}
