//! Opening the folders and files of the tree, one name at a time. Each name is
//! opened inside the folder that is already open, and a symbolic link is refused.
//! A folder that is missing is `None` on read, so a missing folder is no file.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, mkdirat, openat, renameat, statat, unlinkat};
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use v2_sdk::Error;
use v2_storage::error::{failed, forbidden, invalid, no_file};
use v2_storage::Stat;

use crate::upload::UPLOAD;

/// A folder that is open. Shared, so a job on the blocking pool can keep it.
pub type Dir = Arc<OwnedFd>;
/// A file that is open.
pub type Handle = OwnedFd;

/// What a name in a folder is. A link is `Other`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Folder,
    File,
    /// The temporary file of an upload, hidden as every name with a dot.
    Upload,
    Other,
}

fn dir_flags() -> OFlags {
    OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn file_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC
}

/// A system error, as a message that names no path.
fn disk(error: Errno) -> Error {
    failed(format!("the disk refused a step: {error}"))
}

/// The root folder. It is the operator's choice, so a link there is followed.
fn root(path: &Path, create: bool) -> Result<Dir, Error> {
    if create {
        std::fs::create_dir_all(path).map_err(|_| failed("the storage folder cannot be made"))?;
    }
    let text = path.to_str().ok_or_else(|| failed("the storage folder must have a name that is text"))?;
    match openat(CWD, text, OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()) {
        Ok(fd) => Ok(Arc::new(fd)),
        Err(Errno::NOENT) if !create => Err(no_file()),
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

fn step(parent: &Dir, name: &str, create: bool) -> Result<Option<Dir>, Error> {
    match openat(&**parent, name, dir_flags(), Mode::empty()) {
        Ok(fd) => Ok(Some(Arc::new(fd))),
        Err(Errno::NOENT) if create => {
            // Two first uploads may race to make the same folder: an existing one is fine.
            match mkdirat(&**parent, name, Mode::from_raw_mode(0o700)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(disk(error)),
            }
            openat(&**parent, name, dir_flags(), Mode::empty()).map(|fd| Some(Arc::new(fd))).map_err(refused_step)
        }
        Err(Errno::NOENT | Errno::NOTDIR) if !create => Ok(None),
        Err(error) => Err(refused_step(error)),
    }
}

/// A step that failed. A link is refused by name; a file where a folder belongs is
/// refused too, since a write cannot go through it.
fn refused_step(error: Errno) -> Error {
    match error {
        Errno::LOOP => forbidden("the path leads through a link, which storage refuses"),
        Errno::NOTDIR => invalid("a folder of this path is already a file"),
        other => disk(other),
    }
}

/// A regular file, opened for reading. `None` when there is no such file, or when
/// the name is a folder or a special file (a FIFO would block a thread).
pub fn open_file(dir: &Dir, name: &str) -> Result<Option<Handle>, Error> {
    let fd = match openat(&**dir, name, file_flags(), Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::NOTDIR) => return Ok(None),
        Err(Errno::LOOP) => return Err(forbidden("the path leads through a link, which storage refuses")),
        Err(error) => return Err(disk(error)),
    };
    let stat = rustix::fs::fstat(&fd).map_err(disk)?;
    Ok(FileType::from_raw_mode(stat.st_mode).is_file().then_some(fd))
}

/// The size of a regular file, without opening it. `None` when there is none.
pub fn file_size(dir: &Dir, name: &str) -> Result<Option<u64>, Error> {
    Ok(file_stat(dir, name)?.map(|stat| stat.size))
}

/// The size, and a mark that changes with every write: the time and the size.
pub fn file_stat(dir: &Dir, name: &str) -> Result<Option<Stat>, Error> {
    match statat(&**dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode).is_file() => {
            let size = u64::try_from(stat.st_size).unwrap_or(0);
            let etag = format!("\"{:x}-{:x}-{size:x}\"", stat.st_mtime, stat.st_mtime_nsec);
            Ok(Some(Stat { size, etag: Some(etag) }))
        }
        Ok(_) | Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Ok(None),
        Err(error) => Err(disk(error)),
    }
}

/// Whether the file was last written before `age` ago. No file is not old.
pub fn older(dir: &Dir, name: &str, age: Duration) -> Result<bool, Error> {
    match statat(&**dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            let written = UNIX_EPOCH + Duration::from_secs(u64::try_from(stat.st_mtime).unwrap_or(0));
            Ok(written.elapsed().is_ok_and(|since| since > age))
        }
        Err(Errno::NOENT | Errno::NOTDIR) => Ok(false),
        Err(error) => Err(disk(error)),
    }
}

/// Removes a file. `false` when there was none.
pub fn remove(dir: &Dir, name: &str) -> Result<bool, Error> {
    match unlinkat(&**dir, name, AtFlags::empty()) {
        Ok(()) => Ok(true),
        Err(Errno::NOENT | Errno::NOTDIR | Errno::ISDIR) => Ok(false),
        Err(error) => Err(disk(error)),
    }
}

/// Removes the folders of `names` that are empty, the deepest first. The first
/// one, the folder of the tenant, stays. A folder that is in use or not empty
/// ends the walk.
pub fn prune(root_path: &Path, names: &[&str]) {
    for depth in (1..names.len()).rev() {
        let Ok(Some(parent)) = folder(root_path, &names[..depth], false) else { return };
        if unlinkat(&*parent, names[depth], AtFlags::REMOVEDIR).is_err() {
            return;
        }
    }
}

/// Opens a new file for writing. `O_EXCL` makes an existing name an error.
pub fn create_new(dir: &Dir, name: &str) -> Result<Handle, Error> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    openat(&**dir, name, flags, Mode::from_raw_mode(0o600)).map_err(disk)
}

/// Gives the file `from` the name `to`, in place of a file that has it.
pub fn rename(dir: &Dir, from: &str, to: &str) -> Result<(), Error> {
    renameat(&**dir, from, &**dir, to).map_err(|error| match error {
        Errno::ISDIR => invalid("the path is already a folder"),
        other => disk(other),
    })
}

/// The names in a folder with their kind, read as the caller goes on. `None` for a
/// name that is no text, or hidden and no upload.
pub fn entries(dir: &Dir) -> Result<impl Iterator<Item = Result<Option<(String, Entry)>, Error>>, Error> {
    let dir = Arc::clone(dir);
    let all = rustix::fs::Dir::read_from(&*dir).map_err(disk)?;
    Ok(all.map(move |entry| {
        let entry = entry.map_err(disk)?;
        let Some(name) = entry.file_name().to_str().ok().filter(|name| !name.starts_with('.') || name.starts_with(UPLOAD)) else {
            return Ok(None);
        };
        let kind = match entry.file_type() {
            FileType::Unknown => statat(&*dir, name, AtFlags::SYMLINK_NOFOLLOW)
                .map(|stat| FileType::from_raw_mode(stat.st_mode))
                .map_err(disk)?,
            known => known,
        };
        let kind = match kind {
            FileType::Directory => Entry::Folder,
            FileType::RegularFile if name.starts_with(UPLOAD) => Entry::Upload,
            FileType::RegularFile if !name.starts_with('.') => Entry::File,
            _ => Entry::Other,
        };
        Ok(Some((name.to_owned(), kind)))
    }))
}

/// The size of an open file.
pub fn open_size(file: &Handle) -> Result<u64, Error> {
    Ok(u64::try_from(rustix::fs::fstat(file).map_err(disk)?.st_size).unwrap_or(0))
}

/// Reads at `offset`, as much as one call gives. 0 at the end of the file.
pub fn read_at(file: &Handle, into: &mut [u8], offset: u64) -> Result<usize, Error> {
    loop {
        match rustix::io::pread(file, &mut *into, offset) {
            Err(Errno::INTR) => {}
            done => return done.map_err(disk),
        }
    }
}

/// Writes all of `data`, again when a write is interrupted.
pub fn write_all(file: &Handle, mut data: &[u8]) -> Result<(), Error> {
    while !data.is_empty() {
        match rustix::io::write(file, data) {
            Ok(0) => return Err(failed("the disk took no bytes")),
            Ok(written) => data = &data[written..],
            Err(Errno::INTR) => {}
            Err(error) => return Err(disk(error)),
        }
    }
    Ok(())
}
