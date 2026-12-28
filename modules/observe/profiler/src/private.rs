//! `.vector/profile/` in the app folder: of this user, and no one else reads it.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Reports and samples of earlier runs that stay.
const KEPT: usize = 20;

/// A real folder of this user that nobody else can write to.
pub(crate) fn owned(path: &Path) -> Result<(), String> {
    let found = fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !found.is_dir() || !of_this_user(&found) {
        return Err(format!(
            "{} must be a folder of the user who runs this, not writable by others",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn of_this_user(found: &fs::Metadata) -> bool {
    found.uid() == rustix::process::geteuid().as_raw() && found.mode() & 0o022 == 0
}

/// Windows gives a new folder the rights of the folder above it, the app folder.
#[cfg(not(unix))]
fn of_this_user(_: &fs::Metadata) -> bool {
    true
}

/// To write, and on Unix for this user only.
fn writing() -> OpenOptions {
    let mut how = OpenOptions::new();
    #[cfg(unix)]
    how.mode(0o600);
    how.write(true);
    how
}

fn new_file(path: &Path) -> io::Result<File> {
    writing().create_new(true).open(path)
}

/// Makes the folder and gives its path.
pub(crate) fn folder(app: &Path) -> Result<PathBuf, String> {
    let vector = app.join(".vector");
    let folder = vector.join("profile");
    let mut make = DirBuilder::new();
    #[cfg(unix)]
    make.mode(0o700);
    make.recursive(true)
        .create(&folder)
        .map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
    owned(&vector)?;
    owned(&folder)?;
    // Git must not take these files into the project.
    match new_file(&vector.join(".gitignore")).and_then(|mut file| file.write_all(b"*\n")) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            Err(format!("cannot write .vector/.gitignore: {error}"))
        }
        _ => Ok(folder),
    }
}

/// Held as long as the file is open: one run at a time in this app folder.
pub(crate) fn lock(folder: &Path) -> Result<File, String> {
    let file = writing()
        .create(true)
        .truncate(false)
        .open(folder.join("lock"))
        .map_err(|error| format!("cannot open the lock file: {error}"))?;
    file.try_lock()
        .map_err(|_| "another profiler runs in this folder. Wait for it to end.".to_owned())?;
    Ok(file)
}

/// An empty file that only this user reads, before something writes into it.
pub(crate) fn create(path: &Path) -> Result<File, String> {
    new_file(path).map_err(|error| format!("cannot make {}: {error}", path.display()))
}

/// Removes the oldest files of one kind.
pub(crate) fn prune(folder: &Path, start: &str) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(|name| name.starts_with(start)))
        .map(|entry| entry.path())
        .collect();
    // The names start with the time of the run.
    found.sort();
    let over = found.len().saturating_sub(KEPT);
    for old in &found[..over] {
        let _ = fs::remove_file(old);
    }
}
