//! The private files of the guard, outside the project:
//! `~/.local/state/vector2/guard/<hash of the project path>/`.
//!
//! Every program that runs as the same user can write there. The checks below
//! find links, other owners, open modes and damage. They do not find a careful
//! forgery. A sandbox that lets an agent write only inside the project does
//! keep it out.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::change::hex;

const MOST_BYTES: u64 = 256 * 1024;

/// The folder of one project. `home` is the home folder of the person.
pub fn folder(home: &Path, root: &Path) -> PathBuf {
    let name = hex(&Sha256::digest(root.as_os_str().as_encoded_bytes()));
    home.join(".local/state/vector2/guard").join(&name[..32])
}

/// The home of the account, not of `$HOME`: a command could point that into the
/// project. An account that `/etc/passwd` does not list (LDAP, macOS) falls
/// back to `$HOME`.
pub fn home() -> io::Result<PathBuf> {
    account()
        .or_else(std::env::home_dir)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| io::Error::other("set HOME to your home folder"))
}

#[cfg(unix)]
fn account() -> Option<PathBuf> {
    let me = rustix::process::geteuid().as_raw().to_string();
    let users = std::fs::read_to_string("/etc/passwd").ok()?;
    users.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.get(2) == Some(&me.as_str())).then(|| fields.get(5)).flatten().map(PathBuf::from)
    })
}

#[cfg(not(unix))]
fn account() -> Option<PathBuf> {
    None
}

/// The bytes of a private file, or None when it is not there.
#[cfg(unix)]
pub fn read(folder: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let damaged = |why: &str| {
        io::Error::other(format!(
            "{}: {why}. Remove it; open grants and the task are lost",
            folder.join(name).display()
        ))
    };
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(folder.join(name));
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(damaged("cannot be opened as a plain file")),
    };
    let me = rustix::process::geteuid().as_raw();
    let info = file.metadata()?;
    let dir = std::fs::symlink_metadata(folder)?;
    if !dir.is_dir() || dir.uid() != me || dir.mode() & 0o077 != 0 {
        return Err(damaged("its folder is not private to you"));
    }
    if !info.is_file() || info.nlink() != 1 || info.uid() != me || info.mode() & 0o077 != 0 {
        return Err(damaged("is not a private file of yours"));
    }
    if info.len() > MOST_BYTES {
        return Err(damaged("is too large"));
    }
    let mut bytes = Vec::new();
    file.take(MOST_BYTES).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// On Windows the folder of a person belongs to that person alone, unless they
/// opened it: who else may read there is not looked at. Links are refused.
#[cfg(not(unix))]
pub fn read(folder: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    let path = folder.join(name);
    let damaged = |why: &str| {
        io::Error::other(format!("{}: {why}. Remove it; open grants and the task are lost", path.display()))
    };
    let info = match std::fs::symlink_metadata(&path) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(damaged("cannot be looked at")),
    };
    let dir = std::fs::symlink_metadata(folder)?;
    if !info.is_file() || info.is_symlink() || !dir.is_dir() || dir.is_symlink() {
        return Err(damaged("is not a plain file in a plain folder"));
    }
    if info.len() > MOST_BYTES {
        return Err(damaged("is too large"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?.take(MOST_BYTES).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}
