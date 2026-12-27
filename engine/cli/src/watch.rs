//! Looks at the source files and reports what changed. Events of the file system
//! wake it at once; where there are none (Windows folders in WSL, network
//! folders) it looks now and then.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::Sender;

use crate::notify::{self, Notify};

/// The wait between two looks, and of quiet after a change, when polling.
const PAUSE: Duration = Duration::from_millis(200);
/// The quiet after a change that an event told.
const QUIET: Duration = Duration::from_millis(20);
/// A look that needs no event, in case one was lost.
const NET: Duration = Duration::from_secs(2);
const SUFFIXES: [&str; 2] = [".py", ".toml"];

/// Modification time in nanoseconds and size of a file.
pub type Stamp = (u128, u64);
type Snapshot = BTreeMap<PathBuf, Stamp>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Modified,
    Added,
    Removed,
}

/// One file that changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// From the folder of the app, with `/`.
    pub name: String,
    pub how: How,
    /// When it was written. None for a file that is gone.
    pub written: Option<SystemTime>,
}

/// The changes that are seen together.
#[derive(Debug, Clone)]
pub struct Batch {
    pub changes: Vec<Change>,
    /// When the watcher first heard of them.
    pub noticed: Instant,
}

/// The time and size of a file now. None when it cannot be read.
pub fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    let at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((at.as_nanos(), meta.len()))
}

pub struct Watcher {
    folder: PathBuf,
    known: Snapshot,
    pause: Duration,
    notify: Option<Notify>,
}

impl Watcher {
    /// Takes the first snapshot now, so a change after this call is seen. Call
    /// inside the runtime.
    pub fn new(folder: PathBuf) -> Self {
        let mut watcher = Self {
            notify: notify::open(&folder),
            folder,
            known: Snapshot::new(),
            pause: PAUSE,
        };
        watcher.known = watcher.look();
        watcher
    }

    /// Waits for a change, then until the files stay the same for a while.
    pub async fn changed(&mut self) -> Batch {
        let (mut now, noticed) = loop {
            self.wait().await;
            let noticed = Instant::now();
            let found = self.look();
            if found != self.known {
                break (found, noticed);
            }
        };
        loop {
            let quiet = if self.notify.is_some() { QUIET } else { self.pause };
            tokio::time::sleep(quiet).await;
            let more = self.notify.as_ref().is_some_and(Notify::drain);
            let later = self.look();
            if later == now && !more {
                break;
            }
            now = later;
        }
        let before = std::mem::replace(&mut self.known, now);
        let changes = differences(&self.folder, &before, &self.known);
        forget_bytecode(&self.folder, &changes);
        Batch { changes, noticed }
    }

    /// Until something may have changed.
    async fn wait(&self) {
        match &self.notify {
            Some(notify) => {
                // A scan that takes long is not repeated sooner than this.
                let net = NET.max(self.pause);
                let _ = tokio::time::timeout(net, notify.woken()).await;
            }
            None => tokio::time::sleep(self.pause).await,
        }
    }

    /// A scan. A large folder makes the pause longer, so the scans keep the
    /// computer free.
    fn look(&mut self) -> Snapshot {
        let (found, took) = scan(&self.folder, &mut self.notify);
        self.pause = PAUSE.max(took * 10);
        found
    }
}

/// Sends each batch of changes until the receiver is gone. Empty batches (a
/// change that was undone) are skipped.
pub async fn run(mut watcher: Watcher, sender: Sender<Batch>) {
    loop {
        let batch = watcher.changed().await;
        if !batch.changes.is_empty() && sender.send(batch).await.is_err() {
            return;
        }
    }
}

/// A folder is watched before it is read, so nothing comes between the two.
fn scan(folder: &Path, notify: &mut Option<Notify>) -> (Snapshot, Duration) {
    let began = Instant::now();
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(dir) = folders.pop() {
        if notify.as_ref().is_some_and(|notify| !notify.watch(&dir)) {
            *notify = None;
        }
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

fn differences(folder: &Path, before: &Snapshot, after: &Snapshot) -> Vec<Change> {
    let mut paths: Vec<&PathBuf> = before.keys().chain(after.keys()).collect();
    paths.sort();
    paths.dedup();
    paths
        .into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .map(|path| {
            let name = path.strip_prefix(folder).unwrap_or(path.as_path());
            let how = match (before.get(path), after.get(path)) {
                (None, _) => How::Added,
                (_, None) => How::Removed,
                _ => How::Modified,
            };
            let written = after.get(path).map(|(nanos, _)| {
                UNIX_EPOCH + Duration::from_nanos(u64::try_from(*nanos).unwrap_or(u64::MAX))
            });
            Change {
                name: name.to_string_lossy().replace('\\', "/"),
                how,
                written,
            }
        })
        .collect()
}

/// Python trusts its bytecode when the second and the size match. A quick edit
/// of the same size would run the old code, so the cache of the file goes.
pub fn forget_bytecode(folder: &Path, changes: &[Change]) {
    for change in changes {
        let file = folder.join(&change.name);
        if file.extension().is_none_or(|ext| ext != "py") {
            continue;
        }
        let (Some(dir), Some(stem)) = (file.parent(), file.file_stem()) else {
            continue;
        };
        let prefix = format!("{}.", stem.to_string_lossy());
        let Ok(entries) = fs::read_dir(dir.join("__pycache__")) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && name.ends_with(".pyc") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{How, differences, skipped};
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
        let found = differences(folder, &before, &after);
        let told: Vec<_> = found.iter().map(|one| (one.name.as_str(), one.how)).collect();
        assert_eq!(
            told,
            [("a.py", How::Modified), ("gone.toml", How::Removed), ("new.py", How::Added)]
        );
    }
}
