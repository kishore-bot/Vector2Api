use std::fs::{File, Metadata};
use std::io::{ErrorKind, Result};
use std::os::windows::fs::FileExt;
use std::path::Path;

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};

use crate::plain;

/// The regular file `name` below `dir`, with `/` between folders. `None`: there is
/// none that may be shown. The folder itself is the operator's choice, so a link
/// there is followed.
#[must_use]
pub fn file(dir: &Path, name: &str) -> Option<(File, Metadata)> {
    let mut parts: Vec<&str> = name.split('/').collect();
    if !parts.iter().all(|part| plain(part)) {
        return None;
    }
    let last = parts.pop()?;
    let mut folder = Dir::open_ambient_dir(dir, ambient_authority()).ok()?;
    for part in parts {
        folder = folder.open_dir_nofollow(part).ok()?;
    }
    let mut how = OpenOptions::new();
    how.read(true).follow(FollowSymlinks::No);
    let file = folder.open_with(last, &how).ok()?.into_std();
    let meta = file.metadata().ok()?;
    meta.is_file().then_some((file, meta))
}

/// Fills `bytes` from `start`. Each reader names its own place.
///
/// # Errors
/// The file ends before, or the disk refuses.
pub fn read_at(file: &File, mut bytes: &mut [u8], mut start: u64) -> Result<()> {
    while !bytes.is_empty() {
        match file.seek_read(bytes, start) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(read) => {
                bytes = &mut bytes[read..];
                start += read as u64;
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Another handle to the same file, to read it, with a place of its own: a copy of
/// a handle would share the place. The name of the file may be gone already.
///
/// # Errors
/// The system refuses.
pub fn reopen(file: &File) -> Result<File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReOpenFile(original: RawHandle, access: u32, share: u32, flags: u32) -> RawHandle;
    }
    const GENERIC_READ: u32 = 0x8000_0000;
    /// Read, write and delete: what the first handle may do.
    const SHARE_ALL: u32 = 1 | 2 | 4;

    // SAFETY: the handle belongs to `file`, which lives for the call.
    let made = unsafe { ReOpenFile(file.as_raw_handle(), GENERIC_READ, SHARE_ALL, 0) };
    if made as isize == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a new handle that nobody else has; the `File` closes it.
    Ok(unsafe { File::from_raw_handle(made) })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{file, read_at, reopen};

    #[test]
    fn only_plain_files_below_the_folder_are_given() {
        let top = std::env::temp_dir().join(format!("v2-beneath-{}", std::process::id()));
        let dir = top.join("folder");
        fs::create_dir_all(dir.join("in")).unwrap();
        fs::write(top.join("secret"), "no").unwrap();
        fs::write(dir.join("in").join("a.txt"), "yes").unwrap();
        fs::write(dir.join(".env"), "no").unwrap();
        for bad in ["../secret", "in/../../secret", ".env", "ENV~1", "in", "in/a.txt.", "in/a.txt::$DATA", "NUL", "in\\a.txt"] {
            assert!(file(&dir, bad).is_none(), "{bad}");
        }
        let (found, meta) = file(&dir, "in/a.txt").expect("the file");
        let mut two = [0; 2];
        read_at(&found, &mut two, 1).expect("two bytes");
        assert_eq!((&two, meta.len()), (b"es", 3));
        assert!(read_at(&found, &mut two, 2).is_err());
        // A junction needs no rights of an administrator, a link may.
        let made = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(dir.join("out")).arg(&top).output();
        assert!(made.is_ok_and(|made| made.status.success()));
        assert!(file(&dir, "out/secret").is_none());
        fs::remove_dir(dir.join("out")).unwrap();
        fs::remove_dir_all(top).unwrap();
    }

    /// A file of a form is read by the handler and by `save` at the same time.
    #[test]
    fn a_reopened_file_reads_without_moving_the_place_of_the_first() {
        use std::io::{Read, Seek, Write};

        let path = std::env::temp_dir().join(format!("v2-reopen-{}", std::process::id()));
        let mut first = fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        first.write_all(b"0123456789").unwrap();
        first.rewind().unwrap();
        let mut two = [0; 2];
        first.read_exact(&mut two).unwrap();
        let own = reopen(&first).expect("its own handle");
        let mut all = [0; 10];
        read_at(&own, &mut all, 0).expect("all of it");
        assert_eq!((&all, first.stream_position().unwrap()), (b"0123456789", 2));
        // A copy of the handle shares the place, which is why it is not enough.
        read_at(&first.try_clone().unwrap(), &mut two, 6).unwrap();
        assert_eq!(first.stream_position().unwrap(), 8);
    }
}
