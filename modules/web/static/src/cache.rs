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
        let size = bytes.len() as u64;
        if size > self.most {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(old) = inner.files.remove(&path) {
            inner.held -= old.bytes.len() as u64;
        }
        // Room is made with any of the files: they are all read again cheaply.
        while inner.held + size > self.most {
            let Some(path) = inner.files.keys().next().cloned() else { break };
            if let Some(old) = inner.files.remove(&path) {
                inner.held -= old.bytes.len() as u64;
            }
        }
        inner.held += size;
        inner.files.insert(path, Kept { stamp, bytes });
    }
}
