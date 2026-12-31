//! Small files in memory, up to a limit of bytes. A kept file is used only while
//! the file on disk has the same stamp, so a changed file is read again.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use crate::open::Stamp;

struct Kept {
    stamp: Stamp,
    bytes: Arc<[u8]>,
}

/// What one kept file takes of the limit: its bytes and its name. A disk that does
/// not tell `a.js` from `A.js` keeps one file under as many names as clients ask.
fn weight(path: &std::path::Path, bytes: &[u8]) -> u64 {
    bytes.len() as u64 + path.as_os_str().len() as u64
}

#[derive(Default)]
struct Inner {
    files: HashMap<PathBuf, Kept>,
    held: u64,
}

pub(crate) struct Cache {
    most: u64,
    inner: Mutex<Inner>,
}

impl Cache {
    pub(crate) fn new(most: u64) -> Self {
        Self { most, inner: Mutex::default() }
    }

    pub(crate) fn get(&self, path: &PathBuf, stamp: Stamp) -> Option<Arc<[u8]>> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.files.get(path).filter(|kept| kept.stamp == stamp).map(|kept| kept.bytes.clone())
    }

    pub(crate) fn put(&self, path: PathBuf, stamp: Stamp, bytes: Arc<[u8]>) {
        let size = weight(&path, &bytes);
        if size > self.most {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = inner.files.remove(&path) {
            inner.held -= weight(&path, &old.bytes);
        }
        // Room is made with any of the files: they are all read again cheaply.
        while inner.held + size > self.most {
            let Some(path) = inner.files.keys().next().cloned() else { break };
            if let Some(old) = inner.files.remove(&path) {
                inner.held -= weight(&path, &old.bytes);
            }
        }
        inner.held += size;
        inner.files.insert(path, Kept { stamp, bytes });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_count_toward_the_limit() {
        let cache = Cache::new(100);
        let stamp = Stamp { modified: (0, 0), size: 0, node: 0 };
        let empty: Arc<[u8]> = Arc::from([]);
        for n in 0..50 {
            cache.put(PathBuf::from(format!("/folder/file-{n:03}")), stamp, empty.clone());
        }
        let inner = cache.inner.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(inner.held <= 100 && inner.files.len() < 10, "{} names kept", inner.files.len());
    }
}
