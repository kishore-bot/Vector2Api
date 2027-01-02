//! The folder of the files. Only the user who runs the app reads them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use v2_studio_format::AgentsView;

/// The most bytes of one file, and the most files of one kind.
const MOST_FILE: u64 = 16 << 20;
pub(crate) const MOST_FILES: usize = 16;

pub(crate) fn folder(app: &Path) -> PathBuf {
    app.join(".vector").join("pulse").join("agents")
}

/// The user that this process runs as.
#[cfg(target_os = "linux")]
fn me() -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    Ok(fs::metadata("/proc/self")?.uid())
}

/// A Unix without `/proc`, such as macOS.
#[cfg(all(unix, not(target_os = "linux")))]
fn me() -> io::Result<u32> {
    static ME: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    match ME.get() {
        Some(found) => Ok(*found),
        None => owner_of_a_new_file().map(|found| *ME.get_or_init(|| found)),
    }
}

/// The owner of a file that this process makes: its user. The file is new, so a
/// name that somebody else holds is an error and no answer.
#[cfg(all(unix, any(not(target_os = "linux"), test)))]
fn owner_of_a_new_file() -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let path = std::env::temp_dir().join(format!(".v2-me-{}-{nanos}", std::process::id()));
    let file = new_file(&path)?;
    let found = file.metadata();
    let _ = fs::remove_file(&path);
    Ok(found?.uid())
}

/// A real folder, on Unix one of this user that nobody else can write to.
fn private(path: &Path) -> io::Result<()> {
    let found = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    let open = {
        use std::os::unix::fs::MetadataExt;
        found.uid() != me()? || found.mode() & 0o022 != 0
    };
    #[cfg(not(unix))]
    let open = false;
    if !found.is_dir() || open {
        let why = ".vector must be a folder of the user who runs the app, not writable by others";
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    Ok(())
}

fn checked(app: &Path) -> io::Result<PathBuf> {
    let folder = folder(app);
    private(&app.join(".vector"))?;
    private(&app.join(".vector").join("pulse"))?;
    private(&folder)?;
    Ok(folder)
}

fn new_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

fn prepare(app: &Path) -> io::Result<PathBuf> {
    let mut make = fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(folder(app))?;
    let folder = checked(app)?;
    // Git must not take these files into the project.
    match new_file(&app.join(".vector").join(".gitignore")) {
        Ok(mut file) => file.write_all(b"*\n")?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    Ok(folder)
}

/// Writes beside and renames, so a reader sees a whole file.
pub(crate) fn write(app: &Path, name: &str, view: &AgentsView) -> io::Result<()> {
    let folder = prepare(app)?;
    let beside = folder.join(format!("{name}.new"));
    let _ = fs::remove_file(&beside);
    new_file(&beside)?.write_all(&serde_json::to_vec(view)?)?;
    fs::rename(&beside, folder.join(name))
}

/// The files of this form, the newest first.
fn listed(folder: &Path) -> Vec<(SystemTime, PathBuf)> {
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let mut found: Vec<_> = entries
        .flatten()
        .take(1024)
        .filter(|entry| entry.path().extension().is_some_and(|end| end == "json"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    found.sort_by(|a, b| b.cmp(a));
    found
}

/// Removes old files of `kind`, so that restarts do not pile them up.
pub(crate) fn prune(app: &Path, kind: &str) {
    let Ok(folder) = checked(app) else { return };
    let of_kind = listed(&folder).into_iter().filter(|(_, path)| {
        path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(kind))
    });
    for (_, path) in of_kind.skip(MOST_FILES - 1) {
        let _ = fs::remove_file(path);
    }
}

fn one(path: &Path) -> Option<AgentsView> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path).ok()?.take(MOST_FILE).read_to_end(&mut bytes).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn all(app: &Path) -> Vec<AgentsView> {
    let Ok(folder) = checked(app) else { return Vec::new() };
    let found = listed(&folder).into_iter().take(2 * MOST_FILES);
    found.filter_map(|(_, path)| one(&path)).filter(|view| view.format == crate::FORMAT).collect()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{me, owner_of_a_new_file};

    #[test]
    fn the_user_is_also_known_without_proc() {
        assert_eq!(owner_of_a_new_file().expect("a file"), me().expect("proc"));
    }
}
