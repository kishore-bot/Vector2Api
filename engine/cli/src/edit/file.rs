//! Reads and writes the two files. A write goes to a temporary file first and
//! then replaces the old one, so a crash never leaves half a file.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

/// The text of the file, or `None` when it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            format!("{} is not UTF-8. Save it as UTF-8 and try again", path.display())
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// Writes `text` through a temporary file next to `path`.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".vector2-tmp");
    let temp = Path::new(&temp);
    let _ = fs::remove_file(temp);
    let made = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .and_then(|mut file| file.write_all(text.as_bytes()).and_then(|()| file.sync_all()));
    if let Err(error) = made {
        let _ = fs::remove_file(temp);
        return Err(format!("cannot write {}: {error}", path.display()));
    }
    // The new file keeps the rights of the old one.
    if let Ok(old) = fs::metadata(path) {
        let _ = fs::set_permissions(temp, old.permissions());
    }
    fs::rename(temp, path).map_err(|error| {
        let _ = fs::remove_file(temp);
        format!("cannot replace {}: {error}", path.display())
    })
}

/// Deletes the file if it exists.
pub fn delete(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("cannot delete {}: {error}", path.display())),
    }
}
