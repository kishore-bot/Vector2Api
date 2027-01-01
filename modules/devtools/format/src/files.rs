//! Which Python files there are, which of them may be changed, and the folder
//! of the app.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use v2_devtools_core::git;

/// More files than this are not one app. (`Project` removes no unused import
/// from far fewer on.)
const MOST_FILES: usize = 100_000;
const MOST_DEPTH: usize = 64;

/// Folders that hold the code of others.
const OTHERS: [&str; 4] = ["venv", "__pycache__", "node_modules", "site-packages"];

#[derive(Debug, Default)]
pub struct Tree {
    /// Every `.py` file, relative to the root, with `/`, in one order.
    pub files: Vec<String>,
    /// Files that Git ignores: read, never written.
    pub ignored: HashSet<String>,
    /// False when a part of the project could not be seen.
    pub complete: bool,
}

/// The nearest folder with `vector.toml`, else the nearest with
/// `pyproject.toml` or `.git`. False when there is no such folder.
pub fn app_root(from: &Path) -> (PathBuf, bool) {
    let found = from.ancestors().find(|one| one.join("vector.toml").is_file()).or_else(|| {
        from.ancestors().find(|one| one.join("pyproject.toml").is_file() || one.join(".git").exists())
    });
    match found {
        Some(root) => (root.to_path_buf(), true),
        None => (from.to_path_buf(), false),
    }
}

/// `from` relative to `root`, with `/`. None when it is outside.
pub fn relative(root: &Path, from: &Path) -> Option<String> {
    let rest = from.strip_prefix(root).ok()?;
    let parts: Option<Vec<&str>> = rest.components().map(|part| part.as_os_str().to_str()).collect();
    Some(parts?.join("/"))
}

fn walk_folder(root: &Path, folder: &Path, depth: usize, tree: &mut Tree) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        tree.complete = false;
        return;
    };
    for entry in entries {
        if tree.files.len() > MOST_FILES {
            tree.complete = false;
            return;
        }
        let Ok(entry) = entry else {
            tree.complete = false;
            continue;
        };
        let (name, full) = (entry.file_name(), entry.path());
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            tree.complete = false;
            continue;
        };
        let python = name.ends_with(".py");
        if kind.is_dir() {
            // A folder with a `.git` of its own is a submodule: code of somebody else.
            let others = name.starts_with('.')
                || OTHERS.contains(&&*name)
                || full.join("pyvenv.cfg").is_file()
                || full.join(".git").exists();
            if !others && depth < MOST_DEPTH {
                walk_folder(root, &full, depth + 1, tree);
            } else if !others {
                tree.complete = false;
            }
        } else if kind.is_symlink() && full.is_dir() {
            // Its files are not read, so what they use is not known.
            tree.complete = false;
        } else if python {
            match relative(root, &full) {
                Some(path) => tree.files.push(path),
                None => tree.complete = false,
            }
        }
    }
}

/// The files that Git ignores below `root`. Empty outside a repository.
fn ignored(root: &Path) -> Result<HashSet<String>, String> {
    let listed = git::run(root, &["ls-files", "-z", "--others", "--ignored", "--exclude-standard"]);
    match listed {
        Ok(out) => Ok(out
            .split(|byte| *byte == 0)
            .filter_map(|name| std::str::from_utf8(name).ok())
            .filter(|name| name.ends_with(".py"))
            .map(str::to_owned)
            .collect()),
        Err(_) if !root.ancestors().any(|one| one.join(".git").exists()) => Ok(HashSet::new()),
        Err(error) => Err(format!("Git cannot say which files are ignored, so nothing is changed: {error}")),
    }
}

/// # Errors
/// This is a Git repository and Git cannot list the ignored files.
pub fn walk(root: &Path) -> Result<Tree, String> {
    let mut tree = Tree { complete: true, ignored: ignored(root)?, ..Tree::default() };
    walk_folder(root, root, 0, &mut tree);
    if tree.files.len() > MOST_FILES {
        return Err(format!("more than {MOST_FILES} Python files below {}: run it in one app", root.display()));
    }
    tree.files.sort();
    Ok(tree)
}

/// A file that a tool wrote, which would write it again.
pub fn is_made(path: &str, text: &str) -> bool {
    if path.ends_with("_pb2.py") || path.ends_with("_pb2_grpc.py") {
        return true;
    }
    text.lines().take(5).filter(|line| line.trim_start().starts_with('#')).any(|line| {
        ["@generated", "DO NOT EDIT", "Made by `vector2"].iter().any(|mark| line.contains(mark))
    })
}
