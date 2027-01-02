//! Which tool a coding agent asked for, when, how long and whether it worked, for
//! Vector Studio. No argument and no answer is kept.

use std::fs;
use std::path::{Path, PathBuf};

use v2_agent_journal::{Coding, now_ms};

pub struct Asked(Option<Coding>);

/// The levels and folders that are looked through below the start.
const DEPTH: u8 = 2;
const MOST_FOLDERS: usize = 2000;

/// The first folder with a `vector.toml`, level by level, by name.
fn below(start: &Path) -> Option<PathBuf> {
    let mut level = vec![start.to_owned()];
    let mut seen = 0;
    for _ in 0..=DEPTH {
        let mut next = Vec::new();
        for folder in level {
            if folder.join("vector.toml").is_file() {
                return Some(folder);
            }
            seen += 1;
            if seen > MOST_FOLDERS {
                return None;
            }
            let Ok(entries) = fs::read_dir(&folder) else { continue };
            let inside = entries.flatten().filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let skipped = name.starts_with('.') || ["node_modules", "target"].contains(&&*name);
                !skipped && entry.file_type().is_ok_and(|kind| kind.is_dir())
            });
            next.extend(inside.map(|entry| entry.path()));
        }
        next.sort();
        level = next;
    }
    None
}

/// One form of a path: git and Windows write the same folder in two ways.
pub fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The app is the nearest folder with a `vector.toml`, up to the project, or else the
/// first one below it, as Vector Studio looks.
pub fn app_of(from: &Path, root: &Path) -> Option<PathBuf> {
    let (from, root) = (real(from), real(root));
    let above = from
        .ancestors()
        .take_while(|folder| folder.starts_with(&root))
        .find(|folder| folder.join("vector.toml").is_file())
        .map(Path::to_owned);
    above.or_else(|| below(&from))
}

impl Asked {
    /// Without an app nothing is kept.
    pub fn new(app: Option<&Path>) -> Self {
        Self(app.map(|app| Coding::new(app.to_owned())))
    }

    /// Nothing is kept: tests of the protocol.
    #[cfg(test)]
    pub fn off() -> Self {
        Self(None)
    }

    pub fn start(&self) -> u64 {
        now_ms()
    }

    /// `tool` is a name of our list, never the words of the client.
    pub fn done(&self, tool: &str, started: u64, ok: bool) {
        // A folder that cannot be written must not stop the agent, and standard
        // output belongs to the protocol.
        if let Some(coding) = &self.0
            && let Err(error) = coding.asked(tool, started, ok)
        {
            eprintln!("warning: the call is not shown in Vector Studio: {error}");
        }
    }
}
