//! The files of the workers in `.vector/pulse/`. Only the user who runs the app
//! reads them: that is how a second process reaches a running app, without a port.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::snapshot::{FORMAT, Snapshot};

/// A file that is older than this belongs to no running worker.
pub(crate) const STALE_MS: u64 = 5_000;
const MAX_FILE: u64 = 8 << 20;
const MAX_FILES: usize = 128;

fn folder(app: &Path) -> PathBuf {
    app.join(".vector").join("pulse")
}

/// A real folder of this user that nobody else can write to.
fn private(path: &Path) -> io::Result<()> {
    let found = fs::symlink_metadata(path)?;
    if !found.is_dir() || !of_this_user(&found)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            ".vector must be a folder of the user who runs the app, not writable by others",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn of_this_user(found: &fs::Metadata) -> io::Result<bool> {
    Ok(found.uid() == fs::metadata("/proc/self")?.uid() && found.mode() & 0o022 == 0)
}

/// Windows gives a new folder the rights of the folder above it, the app folder.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "Unix may fail")]
fn of_this_user(_: &fs::Metadata) -> io::Result<bool> {
    Ok(true)
}

fn new_folder(path: &Path) -> io::Result<()> {
    let mut make = DirBuilder::new();
    #[cfg(unix)]
    make.mode(0o700);
    make.recursive(true).create(path)
}

fn new_file(path: &Path) -> io::Result<File> {
    let mut make = OpenOptions::new();
    #[cfg(unix)]
    make.mode(0o600);
    make.write(true).create_new(true).open(path)
}

/// The file of this worker. It is removed when the worker stops.
pub(crate) struct Own {
    app: PathBuf,
    name: String,
}

impl Own {
    pub(crate) fn new(app: &Path, pid: u32) -> Self {
        Self { app: app.to_owned(), name: format!("worker-{pid}.json") }
    }

    /// Writes beside and renames, so a reader sees a whole file.
    pub(crate) fn write(&self, snapshot: &Snapshot) -> io::Result<()> {
        let folder = folder(&self.app);
        new_folder(&folder)?;
        private(&self.app.join(".vector"))?;
        private(&folder)?;
        // Git must not take these files into the project.
        let ignore = self.app.join(".vector").join(".gitignore");
        match new_file(&ignore) {
            Ok(mut file) => file.write_all(b"*\n")?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let beside = folder.join(format!("{}.new", self.name));
        let _ = fs::remove_file(&beside);
        let mut file = new_file(&beside)?;
        file.write_all(&serde_json::to_vec(snapshot)?)?;
        // Windows does not rename a file that is open.
        drop(file);
        fs::rename(&beside, folder.join(&self.name))
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let _ = fs::remove_file(folder(&self.app).join(&self.name));
    }
}

/// The files of the workers that run now. Old files are removed.
pub(crate) fn read(app: &Path, now_ms: u64) -> Vec<Snapshot> {
    let folder = folder(app);
    if private(&app.join(".vector")).and_then(|()| private(&folder)).is_err() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten().take(MAX_FILES) {
        let path = entry.path();
        if path.extension().is_none_or(|end| end != "json") {
            continue;
        }
        let Some(snapshot) = one(&path) else {
            continue;
        };
        if snapshot.written_ms + STALE_MS < now_ms {
            let _ = fs::remove_file(&path);
        } else if snapshot.format == FORMAT {
            found.push(snapshot);
        }
    }
    found.sort_by_key(|snapshot| snapshot.pid);
    found
}

fn one(path: &Path) -> Option<Snapshot> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}
