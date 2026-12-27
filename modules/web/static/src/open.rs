//! Opening a file so that it cannot be outside its folder. The kernel checks while
//! it opens (`openat2`, `RESOLVE_BENEATH`): no check is made before and trusted after.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat, openat2};
use rustix::io::Errno;
use v2_sdk::Error;

use crate::name::part_ok;

/// What tells that a file changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// Seconds and nanoseconds of the last change of the content.
    pub modified: (i64, i64),
    pub size: u64,
    pub node: u64,
}

pub(crate) struct Opened {
    pub file: File,
    pub stamp: Stamp,
}

/// Whether this kernel has `openat2` (Linux 5.6 and newer).
pub(crate) fn usable() -> Result<(), Error> {
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    match openat2(CWD, ".", flags, Mode::empty(), ResolveFlags::BENEATH) {
        Err(Errno::NOSYS) => Err(Error::refused("bad_settings", "[static] needs Linux 5.6 or newer")),
        _ => Ok(()),
    }
}

/// The regular file `name` below `dir`. `None`: there is none that may be served.
pub(crate) fn file(dir: &Path, name: &str) -> Option<Opened> {
    let root_flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let root = openat(CWD, dir, root_flags, Mode::empty()).ok()?;
    // NONBLOCK: a pipe put into the folder must not hold the thread.
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
    let mut tries = 0;
    let found = loop {
        match openat2(&root, name, flags, Mode::empty(), resolve) {
            Ok(found) => break found,
            // A rename happened while the kernel checked the path.
            Err(Errno::AGAIN) if tries < 3 => tries += 1,
            Err(_) => return None,
        }
    };
    let file = File::from(found);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || !shown(&file, root.as_raw_fd()) {
        return None;
    }
    let stamp = Stamp { modified: (meta.mtime(), meta.mtime_nsec()), size: meta.len(), node: meta.ino() };
    Some(Opened { file, stamp })
}

/// A link inside the folder may point to a hidden file of it, so the rule about
/// dots is asked of the place the kernel opened.
fn shown(file: &File, root: i32) -> bool {
    let place = |fd: i32| std::fs::read_link(format!("/proc/self/fd/{fd}")).ok();
    let (Some(found), Some(root)) = (place(file.as_raw_fd()), place(root)) else {
        return false;
    };
    let Ok(inside) = found.strip_prefix(&root) else { return false };
    inside.iter().all(|part| part.to_str().is_some_and(part_ok))
}
