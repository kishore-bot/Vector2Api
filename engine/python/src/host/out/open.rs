//! Opening a file of a folder of `[answers]` so that it cannot be outside it.
//! The kernel checks while it opens (`openat2`, `RESOLVE_BENEATH`), as `[static]`
//! does: no check is made first and trusted afterwards.

use std::fs::File;
use std::path::Path;

/// The longest path below its folder, in bytes.
const MOST: usize = 1024;

/// Relative, without `..`, hidden names, backslashes or NUL.
pub(super) fn fits(path: &str) -> bool {
    let part = |one: &str| {
        !one.is_empty() && !one.starts_with('.') && !one.bytes().any(|b| matches!(b, b'\\' | 0))
    };
    !path.is_empty() && path.len() <= MOST && path.split('/').all(part)
}

/// The regular file `name` below `dir`. None: there is none that may be sent.
#[cfg(target_os = "linux")]
pub(super) fn file(dir: &Path, name: &str) -> Option<(File, std::fs::Metadata)> {
    use std::os::fd::AsRawFd;

    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat, openat2};
    use rustix::io::Errno;

    if !fits(name) {
        return None;
    }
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
    // A link inside the folder may point to a hidden file of it, so the rule
    // about dots is asked again of the place the kernel opened.
    let place = |fd: i32| std::fs::read_link(format!("/proc/self/fd/{fd}")).ok();
    let (opened, top) = (place(file.as_raw_fd())?, place(root.as_raw_fd())?);
    let inside = opened.strip_prefix(&top).ok()?;
    let shown = inside.iter().all(|part| part.to_str().is_some_and(|part| !part.starts_with('.')));
    (meta.is_file() && shown).then_some((file, meta))
}

#[cfg(windows)]
pub(super) fn file(dir: &Path, name: &str) -> Option<(File, std::fs::Metadata)> {
    if fits(name) { v2_beneath::file(dir, name) } else { None }
}

/// The time of the last change in nanoseconds, and the number of the file.
#[cfg(unix)]
pub(super) fn mark(meta: &std::fs::Metadata) -> (i64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.mtime().wrapping_mul(1_000_000_000).wrapping_add(meta.mtime_nsec()), meta.ino())
}

/// As on Unix; the number of a file needs an unstable call here.
#[cfg(not(unix))]
pub(super) fn mark(meta: &std::fs::Metadata) -> (i64, u64) {
    let since = meta.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    (since.map_or(0, |since| i64::try_from(since.as_nanos()).unwrap_or(0)), 0)
}

#[cfg(unix)]
pub(super) fn read_at(file: &File, bytes: &mut [u8], start: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, start)
}

#[cfg(windows)]
pub(super) use v2_beneath::read_at;

/// Without `openat2` the folder cannot be held, so nothing is sent.
#[cfg(not(any(target_os = "linux", windows)))]
pub(super) fn file(_: &Path, _: &str) -> Option<(File, std::fs::Metadata)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_leave_its_folder() {
        for bad in [
            "", "/etc/passwd", "../x", "a/../../x", "a/..", ".env", "a/.git/config", "a//b", "a/", "a\\..\\b",
            "a\0.txt",
        ] {
            assert!(!fits(bad), "{bad:?}");
        }
        assert!(fits("2024/invoice 7.pdf"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_out_of_the_folder_is_not_followed() {
        use std::os::unix::fs::symlink;

        let top = std::env::temp_dir().join(format!("v2-out-{}", std::process::id()));
        let dir = top.join("folder");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(top.join("secret"), "no").unwrap();
        std::fs::write(dir.join("a.txt"), "yes").unwrap();
        std::fs::write(dir.join(".hidden"), "no").unwrap();
        symlink(top.join("secret"), dir.join("absolute")).unwrap();
        symlink("../secret", dir.join("relative")).unwrap();
        symlink("..", dir.join("up")).unwrap();
        symlink(".hidden", dir.join("shown")).unwrap();
        symlink("a.txt", dir.join("inside")).unwrap();
        for bad in ["absolute", "relative", "up/secret", "shown", "nothing"] {
            assert!(file(&dir, bad).is_none(), "{bad}");
        }
        assert!(file(&dir, "a.txt").is_some() && file(&dir, "inside").is_some());
        std::fs::remove_dir_all(top).unwrap();
    }
}
