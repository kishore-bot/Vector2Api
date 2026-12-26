//! Looks at the source files now and then and reports what changed. Polling,
//! because system events do not come for Windows folders in WSL.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use tokio::sync::mpsc::Sender;

const PAUSE: Duration = Duration::from_millis(200);
const SUFFIXES: [&str; 2] = [".py", ".toml"];

/// Modification time in nanoseconds and size of each file.
type Snapshot = BTreeMap<PathBuf, (u128, u64)>;

pub struct Watcher {
    folder: PathBuf,
    known: Snapshot,
    pause: Duration,
}

impl Watcher {
    /// Takes the first snapshot now, so a change after this call is seen.
    pub fn new(folder: PathBuf) -> Self {
        let (known, _) = scan(&folder);
        Self {
            folder,
            known,
            pause: PAUSE,
        }
    }

    /// Waits for a change, then until the files stay the same for a pause.
    /// Gives the names relative to the folder.
    pub async fn changed(&mut self) -> Vec<String> {
        let mut now = loop {
            tokio::time::sleep(self.pause).await;
            let found = self.look();
            if found != self.known {
                break found;
            }
        };
        loop {
            tokio::time::sleep(self.pause).await;
            let later = self.look();
            if later == now {
                break;
            }
            now = later;
        }
        let before = std::mem::replace(&mut self.known, now);
        let names = differences(&self.folder, &before, &self.known);
        for name in &names {
            forget_bytecode(&self.folder.join(name));
        }
        names
    }

    /// A scan. A large folder makes the pause longer, so the scans keep the
    /// computer free.
    fn look(&mut self) -> Snapshot {
        let (found, took) = scan(&self.folder);
        self.pause = PAUSE.max(took * 10);
        found
    }
}

/// Sends each batch of changes until the receiver is gone. Empty batches (a
/// change that was undone) are skipped.
pub async fn run(mut watcher: Watcher, sender: Sender<Vec<String>>) {
    loop {
        let names = watcher.changed().await;
        if !names.is_empty() && sender.send(names).await.is_err() {
            return;
        }
    }
}

fn scan(folder: &Path) -> (Snapshot, Duration) {
    let began = Instant::now();
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(dir) = folders.pop() {
        // A file or folder can disappear at any time.
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if skipped(&name) {
                continue;
            }
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !path.join("pyvenv.cfg").exists() {
                    folders.push(path);
                }
            } else if SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
                && let Ok(meta) = entry.metadata()
            {
                let stamp = meta
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(UNIX_EPOCH).ok());
                found.insert(path, (stamp.map_or(0, |at| at.as_nanos()), meta.len()));
            }
        }
    }
    (found, began.elapsed())
}

/// Dot folders, bytecode and packages of the system are never watched.
fn skipped(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("__pycache__") || name.starts_with("node_modules")
}

fn differences(folder: &Path, before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let mut paths: Vec<&PathBuf> = before.keys().chain(after.keys()).collect();
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .map(|path| {
            path.strip_prefix(folder)
                .unwrap_or(path.as_path())
                .display()
                .to_string()
        })
        .collect()
}

/// Python trusts its bytecode when the second and the size match. A quick edit
/// of the same size would run the old code, so the cache of the file goes.
fn forget_bytecode(file: &Path) {
    if file.extension().is_none_or(|ext| ext != "py") {
        return;
    }
    let (Some(dir), Some(stem)) = (file.parent(), file.file_stem()) else {
        return;
    };
    let prefix = format!("{}.", stem.to_string_lossy());
    let Ok(entries) = fs::read_dir(dir.join("__pycache__")) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".pyc") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{differences, skipped};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    #[test]
    fn skips_dot_folders_bytecode_and_packages() {
        assert!(skipped(".git"));
        assert!(skipped("__pycache__"));
        assert!(skipped("node_modules"));
        assert!(!skipped("shop"));
    }

    #[test]
    fn reports_added_changed_and_removed_files() {
        let folder = Path::new("/work/app");
        let mut before = BTreeMap::new();
        before.insert(PathBuf::from("/work/app/a.py"), (1u128, 10u64));
        before.insert(PathBuf::from("/work/app/gone.toml"), (1, 1));
        let mut after = BTreeMap::new();
        after.insert(PathBuf::from("/work/app/a.py"), (2u128, 10u64));
        after.insert(PathBuf::from("/work/app/new.py"), (3, 5));
        let names = differences(folder, &before, &after);
        assert_eq!(names.len(), 3);
        assert!(names.contains(&"a.py".to_string()));
        assert!(names.contains(&"gone.toml".to_string()));
        assert!(names.contains(&"new.py".to_string()));
    }
}
