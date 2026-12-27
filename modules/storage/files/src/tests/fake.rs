//! Storage in memory.

use std::cell::RefCell;
use std::collections::BTreeMap;

use v2_sdk::{Error, Val};

use crate::store::Files;

#[derive(Default)]
pub(super) struct Memory(pub RefCell<BTreeMap<String, Vec<u8>>>, RefCell<Vec<(String, Vec<u8>)>>);

fn missing() -> Error {
    Error::refused("E_NOT_FOUND", "there is no such file")
}

impl Files for Memory {
    async fn get(&self, _: &Val, path: &str) -> Result<Vec<u8>, Error> {
        self.0.borrow().get(path).cloned().ok_or_else(missing)
    }

    async fn delete(&self, _: &Val, path: &str) -> Result<(), Error> {
        self.0.borrow_mut().remove(path).map(drop).ok_or_else(missing)
    }

    async fn size(&self, _: &Val, path: &str) -> Result<Option<u64>, Error> {
        Ok(self.0.borrow().get(path).map(|data| data.len() as u64))
    }

    async fn list(&self, _: &Val, folder: &str) -> Result<Vec<String>, Error> {
        let start = if folder.is_empty() { String::new() } else { format!("{folder}/") };
        Ok(self.0.borrow().keys().filter(|path| path.starts_with(&start)).cloned().collect())
    }

    async fn sizes(&self, who: &Val, folder: &str) -> Result<Vec<(String, u64)>, Error> {
        let paths = self.list(who, folder).await?;
        let files = self.0.borrow();
        Ok(paths.into_iter().map(|path| (path.clone(), files[&path].len() as u64)).collect())
    }

    async fn used(&self, who: &Val) -> Result<u64, Error> {
        Ok(self.sizes(who, "").await?.iter().map(|(_, size)| size).sum())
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
            self.0.borrow_mut().insert(path, data);
        }
        Ok(())
    }

    async fn copy(&self, who: &Val, from: &str, to: &str) -> Result<(), Error> {
        let data = self.get(who, from).await?;
        self.0.borrow_mut().insert(to.into(), data);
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
