//! Writes the wheel: a zip with a fixed order, fixed times and fixed modes, so the
//! same input always gives the same bytes. The file is written to a temp name and
//! renamed at the end, so a failed build never leaves a half wheel behind.

use crate::layout::Files;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

/// `vector2api_my_mod-2.0.0.dev0-py3-none-any.whl`.
pub fn file_name(module: &str, version: &str, tag: &str) -> String {
    format!("vector2api_{}-{version}-{tag}.whl", module.replace('-', "_"))
}

/// The zip bytes. Entries are in path order, with no directory entries and no
/// compression, so the output does not depend on the zip library's defaults.
pub fn zip(files: &Files) -> Result<Vec<u8>, String> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, file) in files {
        let mode = if file.executable { 0o755 } else { 0o644 };
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            // The zip minimum, 1980-01-01 00:00:00, for every entry.
            .last_modified_time(DateTime::default())
            .unix_permissions(mode);
        writer
            .start_file(path.as_str(), options)
            .map_err(|e| format!("cannot add {path} to the wheel: {e}"))?;
        writer
            .write_all(&file.bytes)
            .map_err(|e| format!("cannot write {path} to the wheel: {e}"))?;
    }
    let cursor = writer
        .finish()
        .map_err(|e| format!("cannot finish the wheel: {e}"))?;
    Ok(cursor.into_inner())
}

/// Writes `bytes` to `out_dir/file_name` through a temp file and a rename.
pub fn write_atomic(out_dir: &Path, file_name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let target = out_dir.join(file_name);
    let temp = out_dir.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let result = write_then_rename(&temp, &target, bytes);
    if let Err(e) = result {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot write {}: {e}", target.display()));
    }
    Ok(target)
}

fn write_then_rename(temp: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temp, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_normalises_the_dash() {
        assert_eq!(
            file_name("csv", "2.0.0.dev0", "py3-none-any"),
            "vector2api_csv-2.0.0.dev0-py3-none-any.whl"
        );
        assert_eq!(
            file_name("my-mod", "2.0.0.dev0", "py3-none-win_amd64"),
            "vector2api_my_mod-2.0.0.dev0-py3-none-win_amd64.whl"
        );
    }
}
