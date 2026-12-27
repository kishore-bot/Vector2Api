//! The one place that writes a file of the user: a new file beside it, then
//! renamed over it. It takes only a `Done`, which the checks have made.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use crate::pipeline::Done;

/// Puts the new text where `old` was read. The rights of the file stay.
///
/// # Errors
/// The file is left as it is: it is a link, it cannot be written, or somebody
/// has changed it since it was read.
pub fn replace(path: &Path, old: &[u8], done: &Done) -> Result<(), String> {
    let cannot = |error: std::io::Error| format!("it cannot be written: {error}");
    let rights = fs::symlink_metadata(path).map_err(cannot)?;
    if !rights.is_file() {
        return Err("it is a link or no plain file: format the file itself".to_owned());
    }
    if rights.permissions().readonly() {
        return Err("it is read only".to_owned());
    }
    let name = path.file_name().and_then(|name| name.to_str()).ok_or("its name is not UTF-8")?;
    let beside = path.with_file_name(format!(".{name}.{}.v2format", std::process::id()));
    // `create_new`: never through a link that somebody put there.
    let mut file = OpenOptions::new().write(true).create_new(true).open(&beside).map_err(cannot)?;
    let put = (|| {
        file.write_all(done.text().as_bytes()).map_err(cannot)?;
        file.set_permissions(rights.permissions()).map_err(cannot)?;
        file.sync_all().map_err(cannot)?;
        drop(file);
        if fs::read(path).map_err(cannot)? != old {
            return Err("it was changed while it was formatted. Run the command again".to_owned());
        }
        fs::rename(&beside, path).map_err(cannot)
    })();
    if put.is_err() {
        // What is left over would only be in the way; the first reason counts.
        let _ = fs::remove_file(&beside);
    }
    put
}
