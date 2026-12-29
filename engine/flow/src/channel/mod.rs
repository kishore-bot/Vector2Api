//! A hot channel: many readers share each item, the sender never waits, and a
//! reader that is too slow loses the oldest items and knows how many.
//!
//! One ring holds the items for all readers, and each reader keeps only its
//! place in it. So a send costs one push and the wake-ups of the readers that
//! wait, whatever the number of readers that are busy, and no item is copied.

mod producer;
mod read;
mod send;
mod setting;
mod state;

use std::fmt;
use std::sync::Arc;

pub use producer::Producer;
pub use read::Reader;
pub use setting::Setting;
pub(crate) use state::{End, Home, Inner};

use crate::outcome::{Refused, SendError};

/// A handle to a channel. Clones share it. When the last one is dropped the
/// channel closes, so that no reader waits for ever.
pub struct Channel<T, E = String> {
    handle: Arc<Handle<T, E>>,
}

struct Handle<T, E> {
    inner: Arc<Inner<T, E>>,
}

impl<T, E> Drop for Handle<T, E> {
    fn drop(&mut self) {
        self.inner.end(End::Closed);
    }
}

impl<T, E> Channel<T, E> {
    pub fn new(setting: Setting<T>) -> Self {
        let inner = Arc::new(Inner::new(setting, None));
        Channel {
            handle: Arc::new(Handle { inner }),
        }
    }

    /// A new reader. It gets the kept items and then every new one: none twice
    /// and none left out in between.
    pub fn subscribe(&self) -> Result<Reader<T, E>, Refused> {
        Reader::join(&self.handle.inner)
    }

    /// Gives the item to the readers without waiting. With no reader, and
    /// nothing to keep, this is one atomic load and the item is dropped.
    pub fn send(&self, item: impl Into<Arc<T>>) -> Result<(), SendError> {
        self.handle.inner.send(item)
    }

    /// Whether a send would reach anybody or be kept. Ask before the work of
    /// making an item.
    pub fn wanted(&self) -> bool {
        self.handle.inner.wanted()
    }

    /// Readers get what they hold, then the end.
    pub fn close(&self) {
        self.handle.inner.end(End::Closed);
    }

    /// Readers get what they hold, then this error. All share it.
    pub fn fail(&self, error: E) {
        self.handle.inner.end(End::Failed(Arc::new(error)));
    }
}

impl<T, E> Clone for Channel<T, E> {
    fn clone(&self) -> Self {
        Channel {
            handle: self.handle.clone(),
        }
    }
}

impl<T, E> fmt::Debug for Channel<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Channel")
    }
}
