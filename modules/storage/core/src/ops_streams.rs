//! Reads in pieces: open, next, and the read link. A stream belongs to the caller
//! that opened it, except a stream from a read link, whose random number is its key.

use bytes::Bytes;
use tokio::time::Instant;
use v2_sdk::Error;

use crate::asker::Asker;
use crate::backend::Backend;
use crate::limits::{MAX_LINK_BYTES, now_secs};
use crate::link;
use crate::owner::Owner;
use crate::path::Key;
use crate::query;
use crate::range::Range;
use crate::share;
use crate::storage::{Storage, file_key, share_prefix, signing};
use crate::table::{Slot, lock};

impl<B: Backend> Storage<B> {
    /// Opens a file for reading in pieces, whole or a range of it. Returns the
    /// stream number and the size of the whole file.
    pub(crate) async fn open(&self, who: &Option<Asker>, entry: &str, path: &str, range: Range) -> Result<(i64, u64), Error> {
        let named = self.entry(entry)?;
        let key = file_key(who, path)?;
        let owner = Owner::of(who)?;
        let shared = self.shared();
        lock(&shared).room_for_stream(&owner)?;
        self.sweep();
        let reader = named.backend.read(key, range).await?;
        let size = reader.size();
        let id = lock(&shared).insert_stream(Slot::new(owner, entry, reader))?;
        Ok((id, size))
    }

    /// The next piece of a stream, or `None` at its end. `close` ends it at once.
    /// A stream that fails or is cut short is closed, so it never looks like a normal end.
    pub(crate) async fn next(&self, who: &Option<Asker>, entry: &str, id: i64, close: bool) -> Result<Option<Bytes>, Error> {
        let shared = self.shared();
        let mut slot = lock(&shared).take_stream(id, who, entry)?;
        if close {
            return Ok(None);
        }
        let Some(piece) = slot.body.next().await? else {
            return Ok(None);
        };
        slot.last = Instant::now();
        lock(&shared).put_stream(id, slot);
        Ok(Some(piece))
    }

    /// Opens the file that a read or share link names. Needs no caller: the signature is the permission.
    pub(crate) async fn read_link(&self, entry: &str, text: &str) -> Result<(i64, u64), Error> {
        if text.len() > MAX_LINK_BYTES {
            return Err(query::not_valid());
        }
        let named = self.entry(entry)?;
        let secret = signing(&named.settings)?;
        let now = now_secs();
        let prefix = &named.settings.link_prefix;
        let share_text = share_prefix(&named.settings);
        let is_share = text.strip_prefix(&share_text).is_some_and(|rest| rest.starts_with('?'));
        let target = if is_share {
            share::read(secret, &share_text, text, now)?
        } else {
            link::read(secret, prefix, text, now)?
        };
        let key = Key::in_folder(&target.folder, &target.path)?;
        let shared = self.shared();
        lock(&shared).room_for_stream(&Owner::Link)?;
        self.sweep();
        let reader = named.backend.read(key, None).await?;
        let size = reader.size();
        let id = lock(&shared).insert_stream(Slot::new(Owner::Link, entry, reader))?;
        Ok((id, size))
    }
}
