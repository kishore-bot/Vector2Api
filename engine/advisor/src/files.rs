//! The source files that `files` allows to send, and nothing else.

use std::path::{Path, PathBuf};

/// Characters of one file and of all files together.
const MOST_FILE: u64 = 32 * 1024;
const MOST_ALL: usize = 128 * 1024;
const MOST_FILES: usize = 24;
/// The most entries of the project that are looked at.
const MOST_SEEN: usize = 20_000;

/// `*` and `?` inside one name, `**` for any number of folders.
pub(crate) fn fits(glob: &str, path: &str) -> bool {
    fn segment(glob: &[u8], name: &[u8]) -> bool {
        match glob.split_first() {
            None => name.is_empty(),
            Some((b'*', rest)) => (0..=name.len()).any(|at| segment(rest, &name[at..])),
            Some((b'?', rest)) => name.split_first().is_some_and(|(_, tail)| segment(rest, tail)),
            Some((one, rest)) => name.split_first().is_some_and(|(first, tail)| first == one && segment(rest, tail)),
        }
    }
    fn walk(glob: &[&str], path: &[&str]) -> bool {
        match glob.split_first() {
            None => path.is_empty(),
            Some((&"**", rest)) => (0..=path.len()).any(|at| walk(rest, &path[at..])),
            Some((one, rest)) => path.split_first().is_some_and(|(first, tail)| {
                segment(one.as_bytes(), first.as_bytes()) && walk(rest, tail)
            }),
        }
    }
    let glob: Vec<&str> = glob.split('/').filter(|part| !part.is_empty()).take(12).collect();
    walk(&glob, &path.split('/').collect::<Vec<_>>())
}

/// Whether a file may never be sent or copied, whatever `files` says.
pub(crate) fn private(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "secrets.toml"
        || name.starts_with(".env")
        || [".pem", ".key", ".p12", ".pfx", ".retired"].iter().any(|end| name.ends_with(end))
}

/// Folders that hold no source of the app.
pub(crate) fn skipped(name: &str) -> bool {
    name.starts_with('.') || ["__pycache__", "node_modules", "target", "venv"].contains(&name)
}

/// Every plain file under `root`, as `(name with /, path)`. Links are not followed.
pub(crate) fn walk(root: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let mut folders = vec![(String::new(), root.to_path_buf())];
    let mut seen = 0;
    while let Some((prefix, folder)) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MOST_SEEN {
                return found;
            }
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            let path = format!("{prefix}{name}");
            if kind.is_dir() && !skipped(&name) {
                folders.push((format!("{path}/"), entry.path()));
            } else if kind.is_file() && !private(&name) {
                found.push((path, entry.path()));
            }
        }
    }
    found.sort();
    found
}

/// The allowed files with their text. `notes` says what was left out.
pub(crate) fn allowed(root: &Path, globs: &[String], notes: &mut Vec<String>) -> Vec<(String, String)> {
    let mut sent = Vec::new();
    let mut all = 0;
    let wanted = walk(root).into_iter().filter(|(name, _)| globs.iter().any(|glob| fits(glob, name)));
    for (name, path) in wanted {
        let small = std::fs::metadata(&path).is_ok_and(|found| found.len() <= MOST_FILE);
        let text = small.then(|| std::fs::read_to_string(&path).ok()).flatten();
        match text {
            Some(text) if sent.len() < MOST_FILES && all + text.len() <= MOST_ALL => {
                all += text.len();
                sent.push((name, text));
            }
            _ => notes.push(format!("{name} was not sent: too large, not text, or too many files")),
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::{allowed, fits};

    #[test]
    fn globs_and_private_files() {
        assert!(fits("features/**/*.py", "features/a/b/unit.py") && fits("features/**/*.py", "features/unit.py"));
        assert!(fits("app.py", "app.py") && !fits("app.py", "x/app.py") && !fits("*.py", "x/a.py"));
        let folder = tempfile::tempdir().unwrap();
        for name in ["app.py", "secrets.toml", ".env", "server.pem", ".vector/keys/dev.key"] {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let mut notes = Vec::new();
        let sent = allowed(folder.path(), &["**".into()], &mut notes);
        assert_eq!(sent.iter().map(|one| &*one.0).collect::<Vec<_>>(), ["app.py"]);
        assert!(allowed(folder.path(), &[], &mut notes).is_empty(), "the default sends none");
    }
}
