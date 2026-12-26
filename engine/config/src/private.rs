//! `.vector/`: files of this computer that nobody else may read.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Refuses a `.vector` that somebody else could steer: a link, or a folder of
/// another user. This user, root and the owner of the project may own it: the
/// last one can change the code anyway.
#[cfg(unix)]
fn check_home(home: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let found = match fs::symlink_metadata(home) {
        Ok(found) => found,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let refused = |why: &str| {
        let text = format!("{} {why}", home.display());
        Err(io::Error::new(io::ErrorKind::PermissionDenied, text))
    };
    if found.is_symlink() {
        return refused("is a link. Make it a real folder of this project");
    }
    let project = home.parent().filter(|path| !path.as_os_str().is_empty());
    let project = fs::metadata(project.unwrap_or(Path::new(".")))?.uid();
    let me = rustix::process::geteuid().as_raw();
    if ![me, 0, project].contains(&found.uid()) {
        return refused("belongs to another user. Remove it, or change its owner");
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_home(_: &Path) -> io::Result<()> {
    Ok(())
}

fn make_folder(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// `project/.vector/NAME`, made when missing. Without a name, `.vector` itself.
pub fn private_folder(project: &Path, name: &str) -> io::Result<PathBuf> {
    let home = project.join(".vector");
    check_home(&home)?;
    let folder = match name {
        "" => home.clone(),
        name => home.join(name),
    };
    make_folder(&folder)?;
    let ignore = home.join(".gitignore");
    if !ignore.exists() {
        // Git must never see a key, also in a project without a .gitignore.
        fs::write(ignore, "*\n")?;
    }
    Ok(folder)
}

/// Replaces `path` in one step: others see the old file or the new one, never
/// half of it. The new file is made fresh, so a planted link is not followed,
/// and has its mode from the first moment on.
pub fn replace(path: &Path, text: &str, mode: u32) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let new = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    match fs::remove_file(&new) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let written = create(&new, mode).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, path)
    });
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

fn create(path: &Path, mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}
