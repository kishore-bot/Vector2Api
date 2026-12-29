//! What every provider must do. A backend gets keys that are already checked
//! (`Key`), never a raw client path. The checks, the limits and the signatures
//! live in the core, so a new provider gets them for free.
//!
//! Every method returns a boxed future with no borrow of its arguments, so the
//! traits stay object-safe and the core can hold uploads and streams of any kind.

use std::future::Future;
use std::pin::Pin;

use bytes::Bytes;
use v2_sdk::Error;

use crate::buffer::Budget;
use crate::io::Jobs;
use crate::path::Key;
use crate::range::Range;
use crate::settings::{Entries, Kind, Settings};

/// The future of one provider call.
pub type Fut<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

/// One upload in progress. Its bytes stay out of sight until `commit`.
///
/// `commit` and `abort` borrow the upload, so the core still has it when one of
/// them fails or is cut short, and can cancel what the provider holds.
pub trait Upload: Send {
    /// Appends bytes. The core calls this in order, one call at a time.
    fn write(&mut self, data: Bytes) -> Fut<'_, ()>;
    /// Makes the file visible under its name, replacing an older one. The core
    /// calls it once, and calls `abort` when it fails.
    fn commit(&mut self) -> Fut<'_, ()>;
    /// Throws the bytes away, and any part the provider holds. It may be called
    /// after a failed or cut `commit`, and more than once.
    fn abort(&mut self) -> Fut<'_, ()>;
    /// Best effort and never waits: the core calls it when a call was cut short
    /// and the upload cannot be aborted by a future. Local disk removes its
    /// temporary file here; a provider drops its buffer (its abort runs later).
    fn discard(&mut self);
}

/// A file being read in pieces. Dropping it closes it.
pub trait Reader: Send {
    /// The size of the whole file when it was opened, in bytes, also for a range.
    fn size(&self) -> u64;
    /// The next piece, at most `CHUNK` bytes. `None` is the end of what was asked.
    fn next(&mut self) -> Fut<'_, Option<Bytes>>;
}

/// What is known of a stored file without reading it.
pub struct Stat {
    pub size: u64,
    /// The provider's mark of this version of the file, quoted as in HTTP.
    pub etag: Option<String>,
}

/// A provider. The core makes one for each entry of its kind.
pub trait Backend: Send + Sync + Sized + 'static {
    /// The install name of the module, such as `local`.
    const NAME: &'static str;
    /// The kind of entry this module serves.
    const KIND: Kind;
    /// The version of the module. It is shown in the log.
    const RELEASE: &'static str;

    /// Checks the settings of one entry without opening anything.
    fn check(settings: &Settings) -> Result<(), Error> {
        let _ = settings;
        Ok(())
    }

    /// Makes the backend of one entry. It must not block: connections open later.
    /// `budget` is the memory that the part buffers of the module share.
    fn open(settings: &Settings, jobs: Jobs, budget: Budget) -> Result<Self, Error>;

    /// Starts an upload to `key`. Creates the folders it needs.
    fn begin(&self, key: Key) -> Fut<'_, Box<dyn Upload>>;
    /// Opens a file for reading, whole or `range` of it. A missing file is
    /// `E_NOT_FOUND`; a range that starts past the end is `E_VALIDATION`.
    fn read(&self, key: Key, range: Range) -> Fut<'_, Box<dyn Reader>>;
    /// The size in bytes, or `None` when there is no file.
    fn size(&self, key: Key) -> Fut<'_, Option<u64>>;
    /// The size and the mark of the version, or `None` when there is no file.
    fn stat(&self, key: Key) -> Fut<'_, Option<Stat>> {
        let size = self.size(key);
        Box::pin(async move { Ok(size.await?.map(|size| Stat { size, etag: None })) })
    }
    /// Removes a file. A missing file is `E_NOT_FOUND`.
    fn delete(&self, key: Key) -> Fut<'_, ()>;
    /// Every file below a folder with its size, at most `limit`. More is
    /// `E_VALIDATION`. The sizes come from the listing: no file is asked by itself.
    fn list(&self, folder: Key, limit: usize) -> Fut<'_, Vec<(Key, u64)>>;
    /// A link the provider signs itself, valid for `ttl` seconds, or `None` when
    /// it has none. Local disk has none: its links are signed by the core.
    fn native_link(&self, key: Key, ttl: u64) -> Fut<'_, Option<String>> {
        let _ = (key, ttl);
        Box::pin(async { Ok::<Option<String>, Error>(None) })
    }
}

/// Checks the entries of this module's kind, before the server starts.
pub fn check_entries<B: Backend>(entries: &Entries) -> Result<(), Error> {
    for named in entries.iter().filter(|named| named.settings.kind == B::KIND) {
        B::check(&named.settings)?;
    }
    Ok(())
}
