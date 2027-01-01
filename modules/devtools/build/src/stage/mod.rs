//! The folder that becomes the package: Python, packages and the app, put together
//! in a temporary folder of its own.

pub mod bytecode;
pub mod packages;
pub mod python;
pub mod trim;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::app_files::AppFiles;

pub struct Stage {
    pub root: PathBuf,
    /// Links of the package, which not every system can make on its disk: the place
    /// and the target as it is written.
    pub links: BTreeMap<String, String>,
    /// Folders that are needed though nothing is in them.
    pub empty: BTreeSet<String>,
}

impl Stage {
    /// # Errors
    /// The folder cannot be made.
    pub fn new(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&root).map_err(|error| format!("cannot make {}: {error}", root.display()))?;
        Ok(Self { root, links: BTreeMap::new(), empty: BTreeSet::new() })
    }

    pub fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// # Errors
    /// The file cannot be written.
    pub fn write(&self, rel: &str, text: &[u8]) -> Result<(), String> {
        let path = self.at(rel);
        let made = path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&path, text));
        made.map_err(|error| format!("cannot write {}: {error}", path.display()))
    }

    /// Copies the app. The bytes are read anew, so the modes and times of this
    /// computer stay behind.
    ///
    /// # Errors
    /// A file cannot be read or written.
    pub fn app(&mut self, app: &AppFiles) -> Result<(), String> {
        for (rel, from) in &app.files {
            let text = fs::read(from).map_err(|error| format!("cannot read {}: {error}", from.display()))?;
            self.write(&format!("app/{rel}"), &text)?;
        }
        self.links.extend(app.links.iter().map(|(rel, target)| (format!("app/{rel}"), target.clone())));
        Ok(())
    }

    /// Makes the links on the disk too, so that the package can be started here.
    ///
    /// # Errors
    /// The system makes no links.
    pub fn link(&self) -> Result<(), String> {
        #[cfg(unix)]
        for (rel, target) in &self.links {
            let at = self.at(rel);
            std::os::unix::fs::symlink(target, &at).map_err(|error| format!("cannot make the link {}: {error}", at.display()))?;
        }
        Ok(())
    }
}

/// Every file below `folder`, as `folder/…` with `/`, in order. Links are not followed.
///
/// # Errors
/// A folder cannot be read, or a name is not UTF-8.
pub fn files_below(folder: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut found = Vec::new();
    let mut open = vec![(String::new(), folder.to_path_buf())];
    while let Some((above, folder)) = open.pop() {
        let failed = |error| format!("cannot read {}: {error}", folder.display());
        for entry in fs::read_dir(&folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let name = entry.file_name().into_string().map_err(|name| format!("{name:?} has a name that is not UTF-8"))?;
            let rel = if above.is_empty() { name } else { format!("{above}/{name}") };
            let kind = entry.file_type().map_err(failed)?;
            if kind.is_dir() {
                open.push((rel, entry.path()));
            } else if kind.is_file() {
                found.push((rel, entry.path()));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Takes a file, a link or a whole folder away. Nothing there is fine.
///
/// # Errors
/// It is there and stays.
pub fn remove(path: &Path) -> Result<(), String> {
    let Ok(about) = fs::symlink_metadata(path) else { return Ok(()) };
    let done = match about.is_dir() {
        true => fs::remove_dir_all(path),
        // A link to a folder is taken away as a folder on Windows; what it points to stays.
        false => fs::remove_file(path).or_else(|error| fs::remove_dir(path).map_err(|_| error)),
    };
    done.map_err(|error| format!("cannot remove {}: {error}", path.display()))
}
