//! Uploads in pieces: begin, write, end. The bytes of an upload stay out of sight
//! until `end` keeps it. An upload that nobody writes to for a minute is aborted.

use bytes::Bytes;
use tokio::time::Instant;
use v2_sdk::Error;

use crate::asker::Asker;
use crate::backend::Backend;
use crate::error::too_large;
use crate::owner::Owner;
use crate::pending::Pending;
use crate::storage::{Storage, commit, file_key};
use crate::table::{Slot, lock};

impl<B: Backend> Storage<B> {
    /// Starts an upload to `path` and returns its number.
    pub(crate) async fn begin(&self, who: &Option<Asker>, entry: &str, path: &str) -> Result<i64, Error> {
        let named = self.entry(entry)?;
        let key = file_key(who, path)?;
        let owner = Owner::of(who)?;
        let shared = self.shared();
        lock(&shared).room_for_upload(&owner)?;
        self.sweep();
        let upload = named.backend.begin(key).await?;
        let inserted = lock(&shared).insert_upload(Slot::new(owner, entry, upload));
        match inserted {
            Ok(id) => Ok(id),
            // The table was full while the upload was made: the upload is discarded here.
            Err(slot) => {
                drop(Pending::new(shared, slot));
                Err(crate::error::busy())
            }
        }
    }

    /// Appends `data` to an upload. The upload is out of the table while this runs,
    /// so a second call on it waits as "no such upload" rather than mixing bytes.
    pub(crate) async fn write(&self, who: &Option<Asker>, entry: &str, id: i64, data: Bytes) -> Result<(), Error> {
        let max = self.entry(entry)?.settings.max_size;
        let shared = self.shared();
        let slot = lock(&shared).take_upload(id, who, entry)?;
        let mut pending = Pending::new(shared.clone(), slot);
        let size = data.len();
        let total = pending.slot()?.written.saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
        // Too big: the upload stays out of the table, and its bytes are discarded.
        if total > max {
            return Err(too_large(max));
        }
        pending.slot()?.body.write(data).await?;
        let slot = pending.slot()?;
        slot.written = total;
        slot.last = Instant::now();
        let slot = pending.finish()?;
        lock(&shared).put_upload(id, slot);
        Ok(())
    }

    /// Ends an upload: `keep` makes the file, otherwise the bytes are thrown away.
    pub(crate) async fn end(&self, who: &Option<Asker>, entry: &str, id: i64, keep: bool) -> Result<(), Error> {
        let shared = self.shared();
        let place = if keep { Some(self.commit_place()?) } else { None };
        let slot = lock(&shared).take_upload(id, who, entry)?;
        let mut pending = Pending::new(shared, slot);
        match place {
            Some(place) => commit(pending, place).await,
            None => {
                // Cut short, the upload goes back to the table and is aborted again.
                let done = pending.slot()?.body.abort().await;
                drop(pending.finish()?);
                done
            }
        }
    }
}
