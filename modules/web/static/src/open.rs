//! Opening a file so that it cannot be outside its folder. `beneath_linux.rs` lets
//! the kernel check it, `beneath_windows.rs` opens one folder after the other.

use std::fs::File;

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

#[cfg(unix)]
#[path = "beneath_linux.rs"]
mod beneath;
#[cfg(windows)]
#[path = "beneath_windows.rs"]
mod beneath;

pub(crate) use beneath::{file, usable};

/// Fills `bytes` from `start` without moving a shared place in the file.
#[cfg(unix)]
pub(crate) fn read_at(file: &File, bytes: &mut [u8], start: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, start)
}

#[cfg(windows)]
pub(crate) use v2_beneath::read_at;
