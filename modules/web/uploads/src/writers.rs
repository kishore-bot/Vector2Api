//! Who writes an upload now. A client whose connection was cut begins again while
//! the old request may still hang, so the newest writer takes over at once and the
//! older ones store nothing more. So two are never both told that their bytes at
//! one offset were kept. It counts in one process.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::MutexGuard;

#[derive(Default)]
struct Upload {
    /// The number of the newest writer.
    newest: AtomicU64,
    /// Held while a part is stored.
    storing: tokio::sync::Mutex<()>,
}

/// Only uploads that are written at this moment.
static UPLOADS: Mutex<Option<HashMap<String, Arc<Upload>>>> = Mutex::new(None);

/// One `PATCH`, until it is dropped.
pub(crate) struct Writer {
    name: String,
    number: u64,
    upload: Arc<Upload>,
}

impl Writer {
    /// Takes the upload `id` of `owner` over. When this returns, no older writer
    /// stores a part any more: what it stored before can be read.
    pub(crate) async fn take(owner: &str, id: &str) -> Self {
        let name = format!("{owner}\n{id}");
        let upload = {
            let mut uploads = UPLOADS.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(uploads.get_or_insert_default().entry(name.clone()).or_default())
        };
        let number = upload.newest.fetch_add(1, Ordering::SeqCst) + 1;
        let writer = Self { name, number, upload };
        drop(writer.upload.storing.lock().await);
        writer
    }

    /// The right to store one part. `None`: a newer writer has taken over.
    pub(crate) async fn store(&self) -> Option<MutexGuard<'_, ()>> {
        let held = self.upload.storing.lock().await;
        (self.upload.newest.load(Ordering::SeqCst) == self.number).then_some(held)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let mut uploads = UPLOADS.lock().unwrap_or_else(PoisonError::into_inner);
        // This one and the map: nobody else writes it.
        if Arc::strong_count(&self.upload) == 2
            && let Some(uploads) = uploads.as_mut()
        {
            uploads.remove(&self.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{UPLOADS, Writer};

    #[tokio::test]
    async fn the_newest_writer_stores_and_nothing_stays_behind() {
        let old = Writer::take("writers-test", "a").await;
        assert!(old.store().await.is_some());
        let new = Writer::take("writers-test", "a").await;
        let other = Writer::take("writers-test", "b").await;
        assert!(old.store().await.is_none() && new.store().await.is_some() && other.store().await.is_some());
        drop(new);
        assert!(old.store().await.is_none(), "an old one does not come back");
        drop((old, other));
        let held = UPLOADS.lock().expect("a lock");
        assert!(held.as_ref().is_none_or(|all| !all.keys().any(|name| name.starts_with("writers-test"))));
    }
}
