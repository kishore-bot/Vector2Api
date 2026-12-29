//! How a channel behaves.

use std::fmt;

/// The settings of a channel. Every number has a limit.
pub struct Setting<T> {
    pub(crate) keep: usize,
    pub(crate) buffer: usize,
    pub(crate) readers: usize,
    pub(crate) bytes: usize,
    pub(crate) size: fn(&T) -> usize,
    /// Set for "only the newest value".
    pub(crate) same: Option<fn(&T, &T) -> bool>,
    /// Items are stored also while nobody reads.
    pub(crate) stay: bool,
}

/// The most items in one ring and readers of one channel.
const MOST: usize = 1 << 16;

impl<T> Default for Setting<T> {
    /// Events: nothing kept for new readers, 64 behind at most, 256 readers.
    fn default() -> Self {
        Setting {
            keep: 0,
            buffer: 64,
            readers: 256,
            bytes: 1 << 20,
            size: |_| 0,
            same: None,
            stay: false,
        }
    }
}

impl<T> Setting<T> {
    /// How many old items a new reader gets. Above 0 they are stored also
    /// while nobody reads.
    pub fn keep(mut self, items: usize) -> Self {
        self.keep = items.min(MOST);
        self.stay = self.keep > 0 || self.same.is_some();
        self
    }

    /// How many items a reader may be behind before it loses the oldest.
    pub fn buffer(mut self, items: usize) -> Self {
        self.buffer = items.clamp(1, MOST);
        self
    }

    pub fn readers(mut self, limit: usize) -> Self {
        self.readers = limit.clamp(1, MOST);
        self
    }

    /// The most bytes the stored items may hold, by `size`. The newest item is
    /// stored even if it alone is larger.
    pub fn bytes(mut self, limit: usize, size: fn(&T) -> usize) -> Self {
        self.bytes = limit;
        self.size = size;
        self
    }

    /// Nothing is stored while nobody reads, also with `keep` or `latest`: a
    /// new first reader never gets an old value. Call it after those.
    pub fn only_while_read(mut self) -> Self {
        self.stay = false;
        self
    }

    pub(crate) fn kept(&self) -> usize {
        if self.same.is_some() { 1 } else { self.keep }
    }

    /// The length of the ring.
    pub(crate) fn room(&self) -> usize {
        if self.same.is_some() {
            1
        } else {
            self.buffer.max(self.keep)
        }
    }
}

impl<T: PartialEq> Setting<T> {
    /// Only the newest value: a new reader gets it, a slow reader skips to it,
    /// and a value equal to the one before is not sent again. `keep` and
    /// `buffer` do not count then.
    pub fn latest(mut self) -> Self {
        self.same = Some(|a, b| a == b);
        self.stay = true;
        self
    }
}

impl<T> Clone for Setting<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Setting<T> {}

impl<T> fmt::Debug for Setting<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Setting")
            .field("keep", &self.keep)
            .field("buffer", &self.buffer)
            .field("readers", &self.readers)
            .field("bytes", &self.bytes)
            .field("latest", &self.same.is_some())
            .field("stay", &self.stay)
            .finish()
    }
}
