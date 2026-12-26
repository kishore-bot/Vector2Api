//! Finds `vector.toml` and the `vector2` of the project's own `.venv`. Never a
//! `vector2` from PATH or another Python, and nothing is installed.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

const MAX_DEPTH: u8 = 2;
const MAX_FOLDERS: usize = 2000;
const SKIPPED: [&str; 5] = ["node_modules", "target", "dist", "build", "__pycache__"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Vector2 {
    Found(PathBuf),
    /// There is a Linux `.venv`, but this server runs on Windows.
    OtherSystem,
    Missing,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub vector2: Vector2,
}

impl Project {
    pub fn at(root: PathBuf) -> Self {
        let vector2 = vector2_in(&root, cfg!(windows));
        Self { root, vector2 }
    }

    /// The folder nearest to the top that holds `vector.toml`.
    pub fn find(folders: &[PathBuf]) -> Option<Self> {
        let mut queue: VecDeque<(PathBuf, u8)> =
            folders.iter().map(|folder| (folder.clone(), 0)).collect();
        let mut seen = 0;
        while let Some((folder, depth)) = queue.pop_front() {
            if folder.join("vector.toml").is_file() {
                return Some(Self::at(folder));
            }
            seen += 1;
            if depth == MAX_DEPTH || seen > MAX_FOLDERS {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            let mut below: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    !name.starts_with('.') && !SKIPPED.contains(&&*name)
                })
                .map(|entry| entry.path())
                .collect();
            below.sort();
            queue.extend(below.into_iter().map(|path| (path, depth + 1)));
        }
        None
    }
}

/// The `vector2` of `.venv` in `root`, as made on Windows or on Unix.
pub fn vector2_in(root: &Path, windows: bool) -> Vector2 {
    let venv = root.join(".venv");
    let unix = venv.join("bin").join("vector2");
    let win = venv.join("Scripts").join("vector2.exe");
    let (own, other) = if windows { (win, unix) } else { (unix, win) };
    if own.is_file() {
        Vector2::Found(own)
    } else if other.is_file() && windows {
        Vector2::OtherSystem
    } else {
        Vector2::Missing
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Project, Vector2, vector2_in};

    fn folder(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("v2-studio-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("folder");
        root
    }

    fn file(path: std::path::PathBuf) {
        fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        fs::write(path, "").expect("file");
    }

    #[test]
    fn only_the_venv_of_this_system_is_used() {
        let root = folder("venv");
        assert_eq!(vector2_in(&root, false), Vector2::Missing);
        file(root.join(".venv/bin/vector2"));
        assert!(matches!(vector2_in(&root, false), Vector2::Found(_)));
        assert_eq!(vector2_in(&root, true), Vector2::OtherSystem);
        file(root.join(".venv/Scripts/vector2.exe"));
        assert!(matches!(vector2_in(&root, true), Vector2::Found(_)));
    }

    #[test]
    fn the_project_is_the_nearest_vector_toml() {
        let root = folder("find");
        file(root.join("node_modules/x/vector.toml"));
        file(root.join("apps/shop/vector.toml"));
        let found = Project::find(std::slice::from_ref(&root)).expect("project");
        assert_eq!(found.root, root.join("apps/shop"));
    }
}
