//! The files of the workers in `.vector/pulse/`. Only the user who runs the app
//! reads them: that is how a second process reaches a running app, without a port.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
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
    let mine = fs::metadata("/proc/self")?.uid();
    if !found.is_dir() || found.uid() != mine || found.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            ".vector must be a folder of the user who runs the app, not writable by others",
        ));
    }
    Ok(())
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
        let mut make = DirBuilder::new();
        make.recursive(true).mode(0o700).create(&folder)?;
        private(&self.app.join(".vector"))?;
        private(&folder)?;
        // Git must not take these files into the project.
        let ignore = self.app.join(".vector").join(".gitignore");
        match OpenOptions::new().write(true).create_new(true).mode(0o600).open(ignore) {
            Ok(mut file) => file.write_all(b"*\n")?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let beside = folder.join(format!("{}.new", self.name));
        let _ = fs::remove_file(&beside);
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&beside)?;
        file.write_all(&serde_json::to_vec(snapshot)?)?;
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
