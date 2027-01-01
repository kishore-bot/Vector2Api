//! Reads in pieces. Each one is a flow of the engine, which knows who opened it
//! and closes it when the reader leaves or goes quiet. What storage keeps is a
//! seat, so one tenant cannot hold every open file.

use v2_sdk::Error;

use crate::asker::Asker;
use crate::backend::{Backend, Reader, Stat};
use crate::error::no_file;
use crate::limits::{MAX_LINK_BYTES, now_secs};
use crate::link;
use crate::path::Key;
use crate::query;
use crate::range::Range;
use crate::share;
use crate::storage::{Entry, Storage, file_key, share_prefix, signing};
use crate::table::{Shared, lock};

/// The place of one open read, given back when it is dropped.
pub(crate) struct Seat {
    shared: Shared,
    folder: Option<String>,
}

impl Seat {
    fn take(shared: Shared, folder: Option<String>) -> Result<Self, Error> {
        lock(&shared).take_stream_seat(folder.as_deref())?;
        Ok(Self { shared, folder })
    }

    fn of_link(shared: Shared, key: &Key) -> Result<Self, Error> {
        let links = format!("link:{}", key.tenant_folder());
        lock(&shared).take_link_seat(&links)?;
        Ok(Self { shared, folder: Some(links) })
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        lock(&self.shared).free_stream_seat(self.folder.as_deref());
    }
}

impl<B: Backend> Storage<B> {
    /// Opens a file for reading in pieces, whole or a range of it.
    pub(crate) async fn open(
        &self,
        who: &Option<Asker>,
        entry: &str,
        path: &str,
        range: Range,
    ) -> Result<(Seat, Box<dyn Reader>), Error> {
        let named = self.entry(entry)?;
        let key = file_key(who, path)?;
        let seat = Seat::take(self.shared(), Some(Asker::tenant(who)?.folder()))?;
        self.sweep();
        let reader = named.backend.read(key, range).await?;
        Ok((seat, reader))
    }

    /// The file that a read or share link names, after its signature and time are
    /// checked. Needs no caller: the signature is the permission.
    fn linked(&self, entry: &str, text: &str) -> Result<(&Entry<B>, Key), Error> {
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
            share::read(secret, &named.name, &share_text, text, now)?
        } else {
            link::read(secret, &named.name, prefix, text, now)?
        };
        Ok((named, Key::in_folder(&target.folder, &target.path)?))
    }

    /// The size and the mark of the file of a link, and its path.
    pub(crate) async fn link_stat(&self, entry: &str, text: &str) -> Result<(Stat, String), Error> {
        let (named, key) = self.linked(entry, text)?;
        let path = key.path();
        let stat = named.backend.stat(key).await?.ok_or_else(no_file)?;
        Ok((stat, path))
    }

    /// Opens the file of a link, whole or a range of it. Its seat counts for the
    /// tenant whose file it is, apart from the reads of the signed-in callers.
    pub(crate) async fn read_link(
        &self,
        entry: &str,
        text: &str,
        range: Range,
    ) -> Result<(Seat, Box<dyn Reader>), Error> {
        let (named, key) = self.linked(entry, text)?;
        let seat = Seat::of_link(self.shared(), &key)?;
        self.sweep();
        let reader = named.backend.read(key, range).await?;
        Ok((seat, reader))
    }
}
