//! An upload on local disk: bytes go to a hidden temporary file in the folder of
//! the target, and `commit` renames it over the name. The temporary file's name
//! starts with a dot, so listings skip it. A temporary file that is not renamed
//! is removed when its owner goes away, even if the commit was cancelled. One that
//! a killed process left is removed by a listing a day later.
//! Nothing is synced to the disk, as in 1.0.0: see the module text in `lib.rs`.

use std::sync::Arc;

use bytes::Bytes;
use v2_storage::error::failed;
use v2_storage::{Fut, Jobs, Upload};

use crate::dirs::{self, Dir, Handle};

/// How the name of a temporary file starts.
pub const UPLOAD: &str = ".upload-";

pub struct LocalUpload {
    pub dir: Dir,
    pub name: String,
    /// The hidden temporary file. Empty once it is renamed or removed.
    pub temp: String,
    pub file: Option<Arc<Handle>>,
    pub jobs: Jobs,
}

/// A temporary file that is still to be renamed. Its `Drop` removes the file
/// unless the rename was done, so a commit that never runs leaves nothing behind.
struct Temp {
    dir: Dir,
    name: String,
    temp: String,
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.temp.is_empty() {
            let _ = dirs::remove(&self.dir, &self.temp);
        }
    }
}

impl Upload for LocalUpload {
    fn write(&mut self, data: Bytes) -> Fut<'_, ()> {
        let file = self.file.clone();
        let jobs = self.jobs.clone();
        Box::pin(async move {
            let fd = file.ok_or_else(|| failed("the upload was already finished"))?;
            jobs.run(move || dirs::write_all(&fd, &data)).await
        })
    }

    fn commit(&mut self) -> Fut<'_, ()> {
        // The handle is closed first: the bytes are in the kernel once written.
        self.file = None;
        let guard = Temp { dir: Arc::clone(&self.dir), name: self.name.clone(), temp: std::mem::take(&mut self.temp) };
        let jobs = self.jobs.clone();
        Box::pin(async move {
            jobs.run(move || {
                let mut guard = guard;
                dirs::rename(&guard.dir, &guard.temp, &guard.name)?;
                guard.temp.clear();
                Ok(())
            })
            .await
        })
    }

    fn abort(&mut self) -> Fut<'_, ()> {
        self.discard();
        Box::pin(async { Ok(()) })
    }

    fn discard(&mut self) {
        self.file = None;
        let temp = std::mem::take(&mut self.temp);
        if !temp.is_empty() {
            let _ = dirs::remove(&self.dir, &temp);
        }
    }
}

impl Drop for LocalUpload {
    fn drop(&mut self) {
        self.discard();
    }
}
