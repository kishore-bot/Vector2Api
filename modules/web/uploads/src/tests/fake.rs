//! Storage in memory.

use std::cell::RefCell;
use std::collections::BTreeMap;

use v2_sdk::{Error, Val};

use crate::store::Files;

#[derive(Default)]
pub(super) struct Memory {
    pub files: RefCell<BTreeMap<String, Vec<u8>>>,
    open: RefCell<Vec<(String, Vec<u8>)>>,
    pub quota: Option<u64>,
    /// A file that cannot be read or removed.
    pub broken: Option<String>,
}

fn missing() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such file")
}

impl Files for Memory {
    async fn put(&self, _: &Val, path: &str, data: Vec<u8>) -> Result<(), Error> {
        // Storage needs its time, and others go on meanwhile.
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        self.files.borrow_mut().insert(path.into(), data);
        Ok(())
    }

    async fn get(&self, _: &Val, path: &str) -> Result<Vec<u8>, Error> {
        if self.broken.as_deref() == Some(path) {
            return Err(Error::failed("disk", "broken"));
        }
        self.files.borrow().get(path).cloned().ok_or_else(missing)
    }

    async fn delete(&self, _: &Val, path: &str) -> Result<(), Error> {
        if self.broken.as_deref() == Some(path) {
            return Err(Error::failed("disk", "broken"));
        }
        self.files.borrow_mut().remove(path).map(drop).ok_or_else(missing)
    }

    async fn size(&self, _: &Val, path: &str) -> Result<Option<u64>, Error> {
        Ok(self.files.borrow().get(path).map(|data| data.len() as u64))
    }

    async fn list(&self, _: &Val, folder: &str) -> Result<Vec<String>, Error> {
        let start = format!("{folder}/");
        Ok(self.files.borrow().keys().filter(|path| path.starts_with(&start)).cloned().collect())
    }

    async fn begin(&self, _: &Val, path: &str) -> Result<i64, Error> {
        let mut open = self.open.borrow_mut();
        open.push((path.into(), Vec::new()));
        Ok(open.len() as i64 - 1)
    }

    async fn write(&self, _: &Val, upload: i64, data: Vec<u8>) -> Result<(), Error> {
        self.open.borrow_mut()[upload as usize].1.extend(data);
        Ok(())
    }

    async fn used(&self, _: &Val) -> Result<u64, Error> {
        // So that requests at the same moment take turns here.
        tokio::task::yield_now().await;
        // The notes are another tenant's in storage.
        let files = self.files.borrow();
        let mine = files.iter().filter(|(path, _)| !path.starts_with("_index/"));
        Ok(mine.map(|(_, data)| data.len() as u64).sum())
    }

    async fn quota(&self) -> Result<Option<u64>, Error> {
        Ok(self.quota)
    }

    async fn end(&self, _: &Val, upload: i64, keep: bool) -> Result<(), Error> {
        let (path, data) = self.open.borrow()[upload as usize].clone();
        if keep {
            self.files.borrow_mut().insert(path, data);
        }
        Ok(())
    }
}

/// A body in pieces that ends, or fails after them.
pub(super) struct Sent(pub Vec<Vec<u8>>, pub bool);

impl crate::body::Body for Sent {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Error> {
        if !self.0.is_empty() {
            return Ok(Some(self.0.remove(0)));
        }
        if self.1 { Err(Error::refused("E_GONE", "the client left")) } else { Ok(None) }
    }
}
