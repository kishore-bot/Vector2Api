//! The one who computes for a channel of a hub.

use std::fmt;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll};

use super::{End, Inner};
use crate::outcome::SendError;

/// Handed out by [`Hub::share`](crate::Hub::share) to the first reader of a
/// key: run it until [`ended`](Self::ended). Dropping it without
/// [`finish`](Self::finish) or [`fail`](Self::fail) is a fault for the readers,
/// so none of them waits for a task that is gone.
pub struct Producer<T, E = String> {
    inner: Arc<Inner<T, E>>,
}

impl<T, E> Producer<T, E> {
    pub(crate) fn new(inner: Arc<Inner<T, E>>) -> Self {
        Producer { inner }
    }

    /// [`SendError::Closed`] means that the channel ended: stop. So it does
    /// from the moment the last reader left, where nothing is stored.
    pub fn send(&mut self, item: impl Into<Arc<T>>) -> Result<(), SendError> {
        self.inner.send(item)
    }

    /// Ready when this channel will never have a reader again: the last one
    /// left, or the hub closed it. A later reader of the key gets a new channel
    /// with a new producer, also one that comes while this one is being woken.
    /// With a setting that stores items the channel stays as long as it holds
    /// one, and this producer with it.
    pub fn poll_ended(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        self.inner.poll_ended(cx)
    }

    pub async fn ended(&mut self) {
        poll_fn(|cx| self.poll_ended(cx)).await
    }

    pub fn finish(self) {
        self.inner.end(End::Closed);
    }

    /// All readers of the key get this error, and the next one starts again.
    pub fn fail(self, error: E) {
        self.inner.end(End::Failed(Arc::new(error)));
    }
}

impl<T, E> Drop for Producer<T, E> {
    fn drop(&mut self) {
        // Does nothing after `finish`, `fail` or the last reader.
        self.inner.end(End::Dropped);
    }
}

impl<T, E> fmt::Debug for Producer<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Producer")
    }
}
