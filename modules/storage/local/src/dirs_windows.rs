//! The steps of `dirs.rs` on Windows. Each name is opened inside the folder that is
//! already open, and a link is refused. The core lets only letters, digits, `_`, `-`
//! and `.` into a name and refuses devices such as `NUL`.

use std::fs::File;
use std::io::{Error as Io, ErrorKind, Write};
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir as Folder, Metadata, OpenOptions};
use v2_sdk::Error;
use v2_storage::Stat;
use v2_storage::error::{failed, forbidden, invalid, no_file};

use crate::upload::UPLOAD;

/// A folder that is open. Shared, so a job on the blocking pool can keep it.
pub type Dir = Arc<Folder>;
/// A file that is open.
pub type Handle = File;

/// What a name in a folder is. A link is `Other`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Folder,
    File,
    /// The temporary file of an upload, hidden as every name with a dot.
    Upload,
    Other,
}

/// A system error, as a message that names no path.
#[expect(clippy::needless_pass_by_value, reason = "for map_err")]
fn disk(error: Io) -> Error {
    failed(format!("the disk refused a step: {}", error.kind()))
}

fn missing(error: &Io) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// The root folder. It is the operator's choice, so a link there is followed.
fn root(path: &Path, create: bool) -> Result<Dir, Error> {
    if create {
        std::fs::create_dir_all(path).map_err(|_| failed("the storage folder cannot be made"))?;
    }
    match Folder::open_ambient_dir(path, ambient_authority()) {
        Ok(dir) => Ok(Arc::new(dir)),
        Err(error) if missing(&error) && !create => Err(no_file()),
        Err(error) => Err(disk(error)),
    }
}

/// The folder `names` below `root`, or `None` when one of them is missing and
/// `create` is false. With `create`, each missing folder is made.
pub fn folder(root_path: &Path, names: &[&str], create: bool) -> Result<Option<Dir>, Error> {
    let mut dir = match root(root_path, create) {
        Ok(dir) => dir,
        Err(_) if !create => return Ok(None),
        Err(error) => return Err(error),
    };
    for name in names {
        match step(&dir, name, create)? {
            Some(next) => dir = next,
            None => return Ok(None),
        }
    }
    Ok(Some(dir))
}

/// The kind of a name, asked of the name itself and not of what a link names.
fn seen(dir: &Dir, name: &str) -> Result<Option<Metadata>, Error> {
    match dir.symlink_metadata(name) {
        Ok(found) => Ok(Some(found)),
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(disk(error)),
    }
}

fn step(parent: &Dir, name: &str, create: bool) -> Result<Option<Dir>, Error> {
    if create {
        // Two first uploads may race to make the same folder: an existing one is fine.
        match parent.create_dir(name) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(disk(error)),
            _ => {}
        }
    }
    let error = match parent.open_dir_nofollow(name) {
        Ok(dir) => return Ok(Some(Arc::new(dir))),
        Err(error) => error,
    };
    // The step is refused already; this only finds the words for it.
    match seen(parent, name)? {
        None if !create => Ok(None),
        Some(found) if found.is_symlink() => Err(forbidden("the path leads through a link, which storage refuses")),
        Some(found) if found.is_file() && create => Err(invalid("a folder of this path is already a file")),
        Some(found) if found.is_file() => Ok(None),
        _ => Err(disk(error)),
    }
}

/// A regular file, opened for reading. `None` when there is no such file, or when
/// the name is a folder.
pub fn open_file(dir: &Dir, name: &str) -> Result<Option<Handle>, Error> {
    let mut how = OpenOptions::new();
    how.read(true).follow(FollowSymlinks::No);
    match dir.open_with(name, &how) {
        Ok(file) => {
            let file = file.into_std();
            let regular = file.metadata().map_err(disk)?.is_file();
            Ok(regular.then_some(file))
        }
        Err(error) => match seen(dir, name)? {
            None => Ok(None),
            Some(found) if found.is_symlink() => Err(forbidden("the path leads through a link, which storage refuses")),
            Some(found) if found.is_dir() => Ok(None),
            Some(_) => Err(disk(error)),
        },
    }
}

/// The size of a regular file, without opening it. `None` when there is none.
pub fn file_size(dir: &Dir, name: &str) -> Result<Option<u64>, Error> {
    Ok(file_stat(dir, name)?.map(|stat| stat.size))
}

/// The size, and a mark that changes with every write: the time and the size.
pub fn file_stat(dir: &Dir, name: &str) -> Result<Option<Stat>, Error> {
    let Some(found) = seen(dir, name)?.filter(Metadata::is_file) else { return Ok(None) };
    let size = found.len();
    let time = found.modified().map_err(disk)?.into_std().duration_since(UNIX_EPOCH).unwrap_or_default();
    let etag = format!("\"{:x}-{:x}-{size:x}\"", time.as_secs(), time.subsec_nanos());
    Ok(Some(Stat { size, etag: Some(etag) }))
}

/// Whether the file was last written before `age` ago. No file is not old.
pub fn older(dir: &Dir, name: &str, age: Duration) -> Result<bool, Error> {
    let Some(found) = seen(dir, name)? else { return Ok(false) };
    let written = found.modified().map_err(disk)?.into_std();
    Ok(written.elapsed().is_ok_and(|since| since > age))
}

/// Removes a file. `false` when there was none.
pub fn remove(dir: &Dir, name: &str) -> Result<bool, Error> {
    if !seen(dir, name)?.is_some_and(|found| found.is_file()) {
        return Ok(false);
    }
    match dir.remove_file(name) {
        Ok(()) => Ok(true),
        Err(error) if missing(&error) => Ok(false),
        Err(error) => Err(disk(error)),
    }
}

/// Removes the folders of `names` that are empty, the deepest first. The first
/// one, the folder of the tenant, stays. A folder that is in use or not empty
/// ends the walk.
pub fn prune(root_path: &Path, names: &[&str]) {
    for depth in (1..names.len()).rev() {
        let Ok(Some(parent)) = folder(root_path, &names[..depth], false) else { return };
        if parent.remove_dir(names[depth]).is_err() {
            return;
        }
    }
}

/// Opens a new file for writing. An existing name is an error.
pub fn create_new(dir: &Dir, name: &str) -> Result<Handle, Error> {
    let mut how = OpenOptions::new();
    how.write(true).create_new(true).follow(FollowSymlinks::No);
    dir.open_with(name, &how).map(cap_std::fs::File::into_std).map_err(disk)
}

/// Gives the file `from` the name `to`, in place of a file that has it.
pub fn rename(dir: &Dir, from: &str, to: &str) -> Result<(), Error> {
    dir.rename(from, dir, to).map_err(|error| match dir.symlink_metadata(to) {
        Ok(found) if found.is_dir() => invalid("the path is already a folder"),
        _ => disk(error),
    })
}

/// The names in a folder with their kind, read as the caller goes on. `None` for a
/// name that is no text, or hidden and no upload.
pub fn entries(dir: &Dir) -> Result<impl Iterator<Item = Result<Option<(String, Entry)>, Error>>, Error> {
    let all = dir.entries().map_err(disk)?;
    Ok(all.map(|entry| {
        let entry = entry.map_err(disk)?;
        let Some(name) = entry.file_name().into_string().ok().filter(|name| !name.starts_with('.') || name.starts_with(UPLOAD)) else {
            return Ok(None);
        };
        let kind = entry.file_type().map_err(disk)?;
        let kind = match (kind.is_symlink(), kind.is_dir(), kind.is_file()) {
            (false, true, _) => Entry::Folder,
            (false, _, true) if name.starts_with(UPLOAD) => Entry::Upload,
            (false, _, true) if !name.starts_with('.') => Entry::File,
            _ => Entry::Other,
        };
        Ok(Some((name, kind)))
    }))
}

/// The size of an open file.
pub fn open_size(file: &Handle) -> Result<u64, Error> {
    Ok(file.metadata().map_err(disk)?.len())
}

/// Reads at `offset`, as much as one call gives. 0 at the end of the file.
pub fn read_at(file: &Handle, into: &mut [u8], offset: u64) -> Result<usize, Error> {
    loop {
        match file.seek_read(into, offset) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            done => return done.map_err(disk),
        }
    }
}

/// Writes all of `data`, again when a write is interrupted.
pub fn write_all(mut file: &Handle, data: &[u8]) -> Result<(), Error> {
    file.write_all(data).map_err(disk)
}
