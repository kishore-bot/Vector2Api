//! Whole-file operations: put, get, size, delete, list, and the signed link.
//! Each one checks the caller, the entry and the limits, then asks the backend.

use bytes::Bytes;
use v2_sdk::Error;

use crate::asker::Asker;
use crate::backend::{Backend, Stat};
use crate::error::{forbidden, too_large};
use crate::limits::{MAX_COUNTED, MAX_LIST, now_secs};
use crate::link;
use crate::owner::Owner;
use crate::path::Key;
use crate::share;
use crate::storage::{Storage, commit, file_key, seconds_in, share_prefix, signing};
use crate::table::Slot;
use crate::pending::Pending;

/// The most bytes that `get` reserves before they arrive.
const FIRST_RESERVE: u64 = 64 * 1024 * 1024;

/// Whether `total` bytes stay within `max`, without overflow.
fn fits(total: u64, more: usize, max: u64) -> bool {
    u64::try_from(more).is_ok_and(|more| total.saturating_add(more) <= max)
}

impl<B: Backend> Storage<B> {
    /// Stores `data` at `path`, replacing a file there. Too big stores nothing.
    pub(crate) async fn put(&self, who: &Option<Asker>, entry: &str, path: &str, data: Bytes) -> Result<(), Error> {
        let named = self.entry(entry)?;
        let key = file_key(who, path)?;
        let max = named.settings.max_size;
        if !fits(0, data.len(), max) {
            return Err(too_large(max));
        }
        self.sweep();
        let upload = named.backend.begin(key).await?;
        // A put is never stored in the table, so its owner is not used.
        let mut pending = Pending::new(self.shared(), Slot::new(Owner::Link, entry, upload));
        pending.slot()?.body.write(data).await?;
        commit(pending, self.commit_place()?).await
    }

    /// The whole file. A file bigger than the limit is `E_TOO_LARGE`: use `open`.
    pub(crate) async fn get(&self, who: &Option<Asker>, entry: &str, path: &str) -> Result<Vec<u8>, Error> {
        let named = self.entry(entry)?;
        let key = file_key(who, path)?;
        let max = named.settings.max_size;
        let mut reader = named.backend.read(key, None).await?;
        if reader.size() > max {
            return Err(too_large(max));
        }
        let mut out = Vec::with_capacity(usize::try_from(reader.size().min(FIRST_RESERVE)).unwrap_or(0));
        // The file may grow after the size check, so the total is checked as it reads.
        while let Some(chunk) = reader.next().await? {
            if !fits(out.len() as u64, chunk.len(), max) {
                return Err(too_large(max));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// The size in bytes, or `None` when there is no file.
    pub(crate) async fn size(&self, who: &Option<Asker>, entry: &str, path: &str) -> Result<Option<u64>, Error> {
        let named = self.entry(entry)?;
        named.backend.size(file_key(who, path)?).await
    }

    /// The size, the type by name and the mark of the version, or `None`.
    pub(crate) async fn stat(&self, who: &Option<Asker>, entry: &str, path: &str) -> Result<Option<Stat>, Error> {
        let named = self.entry(entry)?;
        named.backend.stat(file_key(who, path)?).await
    }

    /// Removes a file. A missing file is `E_NOT_FOUND`.
    pub(crate) async fn delete(&self, who: &Option<Asker>, entry: &str, path: &str) -> Result<(), Error> {
        let named = self.entry(entry)?;
        named.backend.delete(file_key(who, path)?).await
    }

    /// Every file below `folder` of the caller's tenant, as paths. `""` is all of them.
    pub(crate) async fn list(&self, who: &Option<Asker>, entry: &str, folder: &str) -> Result<Vec<String>, Error> {
        let named = self.entry(entry)?;
        let tenant = &Asker::tenant(who)?.tenant;
        let keys = named.backend.list(Key::within(tenant, folder)?, MAX_LIST).await?;
        Ok(keys.iter().map(|(key, _)| key.path()).collect())
    }

    /// Like `list`, with the size of each file.
    pub(crate) async fn sizes(&self, who: &Option<Asker>, entry: &str, folder: &str) -> Result<Vec<(String, u64)>, Error> {
        let named = self.entry(entry)?;
        let tenant = &Asker::tenant(who)?.tenant;
        let keys = named.backend.list(Key::within(tenant, folder)?, MAX_LIST).await?;
        Ok(keys.iter().map(|(key, size)| (key.path(), *size)).collect())
    }

    /// The bytes of all files of the caller's tenant, from one listing. It is not
    /// capped like `list`, so that a large tenant can still be counted.
    pub(crate) async fn used(&self, who: &Option<Asker>, entry: &str) -> Result<u64, Error> {
        let named = self.entry(entry)?;
        let tenant = &Asker::tenant(who)?.tenant;
        let keys = named.backend.list(Key::within(tenant, "")?, MAX_COUNTED).await?;
        Ok(keys.iter().fold(0, |sum, (_, size)| sum.saturating_add(*size)))
    }

    /// A link to one file, valid for `seconds`. A share link needs `files:share`.
    pub(crate) async fn link(&self, who: &Option<Asker>, entry: &str, path: &str, seconds: i64, share: bool) -> Result<String, Error> {
        let named = self.entry(entry)?;
        let asker = Asker::tenant(who)?;
        if share && !asker.has("files:share") {
            return Err(forbidden("creating a share link needs the files:share permission"));
        }
        let ttl = seconds_in(seconds, named.settings.max_link_seconds)?;
        let key = Key::file(&asker.tenant, path)?;
        // A provider may sign its own link, which needs no key here. Share links are always ours.
        if !share
            && let Some(url) = named.backend.native_link(key.clone(), ttl).await?
        {
            return Ok(url);
        }
        let secret = signing(&named.settings)?;
        let expires = now_secs().saturating_add(ttl);
        if share {
            share::make(secret, &named.name, &share_prefix(&named.settings), key.tenant_folder(), &key.path(), expires)
        } else {
            link::make(secret, &named.name, &named.settings.link_prefix, key.tenant_folder(), &key.path(), expires)
        }
    }
}
