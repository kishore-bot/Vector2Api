//! Storage in memory.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use v2_sdk::{Error, Val};

use crate::store::Files;

#[derive(Default)]
pub(super) struct Memory(
    pub RefCell<BTreeMap<String, Vec<u8>>>,
    RefCell<Vec<(String, Vec<u8>)>>,
    /// A disk as Windows has it: it keeps the case of a name and does not tell two
    /// apart by it.
    pub Cell<bool>,
    /// A copy waits before it writes, so that other requests run meanwhile.
    pub Cell<bool>,
    /// The uploads that were abandoned.
    pub RefCell<Vec<i64>>,
    /// The sum of the storage waits after it was made, so that other writes end meanwhile.
    pub Cell<bool>,
);

impl Memory {
    /// The name on the disk that stands for `path`: a file or a folder that is there
    /// already keeps its own case.
    fn real(&self, path: &str) -> String {
        if !self.2.get() {
            return path.to_owned();
        }
        let files = self.0.borrow();
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        if let Some(there) = files.keys().find(|there| same(there, path)) {
            return there.clone();
        }
        let mut ends: Vec<usize> = path.match_indices('/').map(|(at, _)| at).collect();
        ends.reverse();
        for end in ends {
            let folder = |there: &&String| there.get(..=end).is_some_and(|start| same(start, &path[..=end]));
            if let Some(there) = files.keys().find(folder) {
                return format!("{}{}", &there[..=end], &path[end + 1..]);
            }
        }
        path.to_owned()
    }
}

fn missing() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such file")
}

impl Files for Memory {
    async fn get(&self, _: &Val, path: &str) -> Result<Vec<u8>, Error> {
        self.0.borrow().get(&self.real(path)).cloned().ok_or_else(missing)
    }

    async fn delete(&self, _: &Val, path: &str) -> Result<(), Error> {
        let real = self.real(path);
        self.0.borrow_mut().remove(&real).map(drop).ok_or_else(missing)
    }

    async fn size(&self, _: &Val, path: &str) -> Result<Option<u64>, Error> {
        Ok(self.0.borrow().get(&self.real(path)).map(|data| data.len() as u64))
    }

    async fn list(&self, _: &Val, folder: &str) -> Result<Vec<String>, Error> {
        let start = if folder.is_empty() { String::new() } else { self.real(&format!("{folder}/")) };
        Ok(self.0.borrow().keys().filter(|path| path.starts_with(&start)).cloned().collect())
    }

    async fn sizes(&self, who: &Val, folder: &str) -> Result<Vec<(String, u64)>, Error> {
        let paths = self.list(who, folder).await?;
        let files = self.0.borrow();
        Ok(paths.into_iter().map(|path| (path.clone(), files[&path].len() as u64)).collect())
    }

    async fn used(&self, who: &Val) -> Result<u64, Error> {
        let listed = self.sizes(who, "").await?.iter().map(|(_, size)| size).sum();
        // Storage answers what was there when it looked, and the answer takes its time.
        while self.5.get() {
            tokio::task::yield_now().await;
        }
        Ok(listed)
    }

    async fn begin(&self, _: &Val, path: &str) -> Result<i64, Error> {
        let mut open = self.1.borrow_mut();
        open.push((path.into(), Vec::new()));
        Ok(open.len() as i64 - 1)
    }

    async fn write(&self, _: &Val, upload: i64, data: Vec<u8>) -> Result<(), Error> {
        self.1.borrow_mut()[upload as usize].1.extend(data);
        Ok(())
    }

    async fn end(&self, _: &Val, upload: i64, keep: bool) -> Result<(), Error> {
        let (path, data) = self.1.borrow()[upload as usize].clone();
        if keep {
            let real = self.real(&path);
            self.0.borrow_mut().insert(real, data);
        }
        Ok(())
    }

    fn abandon(&self, _: &Val, upload: i64) {
        self.4.borrow_mut().push(upload);
    }

    async fn copy(&self, who: &Val, from: &str, to: &str) -> Result<(), Error> {
        let data = self.get(who, from).await?;
        if self.3.get() {
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
        }
        let real = self.real(to);
        self.0.borrow_mut().insert(real, data);
        let _ = who;
        Ok(())
    }
}

/// A body of one piece.
pub(super) struct Sent(pub Option<Vec<u8>>);

impl crate::body::Body for Sent {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.0.take().filter(|piece| !piece.is_empty()))
    }
}
