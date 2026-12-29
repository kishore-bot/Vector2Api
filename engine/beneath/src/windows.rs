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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{file, read_at};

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
}
