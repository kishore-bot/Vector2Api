//! The sending side of a pipe.

use std::fmt;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll};

use super::{Shared, State, Tail};
use crate::MAX_ITEM;
use crate::outcome::{Fault, SendError, TrySendError};
use crate::sync::lock;
use crate::wake::{store, wake};

/// The one sender. Dropping it without [`finish`](Self::finish) or
/// [`fail`](Self::fail) is a fault for the reader, not an end.
pub struct PipeSender<T, E> {
    shared: Arc<Shared<T, E>>,
    watched: bool,
}

impl<T, E> PipeSender<T, E> {
    pub(super) fn new(shared: Arc<Shared<T, E>>) -> Self {
        PipeSender {
            shared,
            watched: false,
        }
    }

    /// Waits for room, then moves the item in. If this future is dropped while
    /// it waits, the item is dropped and was never sent.
    pub async fn send(&mut self, item: T) -> Result<(), SendError> {
        let size = (self.shared.size)(&item);
        let mut item = Some(item);
        poll_fn(|cx| self.poll_sized(cx, &mut item, size)).await
    }

    /// The poll form of [`send`](Self::send). The item leaves `item` only when
    /// it was taken: it stays there while this is pending and after an error.
    /// An empty `item` is ready at once.
    pub fn poll_send(
        &mut self,
        cx: &mut Context<'_>,
        item: &mut Option<T>,
    ) -> Poll<Result<(), SendError>> {
        let Some(size) = item.as_ref().map(self.shared.size) else {
            return Poll::Ready(Ok(()));
        };
        self.poll_sized(cx, item, size)
    }

    fn poll_sized(
        &mut self,
        cx: &mut Context<'_>,
        item: &mut Option<T>,
        size: usize,
    ) -> Poll<Result<(), SendError>> {
        if size > MAX_ITEM {
            return Poll::Ready(Err(SendError::TooLarge(size)));
        }
        let mut state = lock(&self.shared.state);
        if state.closed {
            return Poll::Ready(Err(SendError::Closed));
        }
        if !self.fits(&state, size) {
            let old = store(&mut state.sender, cx);
            drop(state);
            drop(old);
            return Poll::Pending;
        }
        if let Some(item) = item.take() {
            state.queue.push_back((item, size));
            state.bytes += size;
        }
        let reader = state.reader.take();
        let mine = state.sender.take();
        drop(state);
        drop(mine);
        wake(reader);
        Poll::Ready(Ok(()))
    }

    /// Sends without waiting.
    pub fn try_send(&mut self, item: T) -> Result<(), TrySendError<T>> {
        let size = (self.shared.size)(&item);
        if size > MAX_ITEM {
            return Err(TrySendError::TooLarge(item));
        }
        let mut state = lock(&self.shared.state);
        if state.closed {
            return Err(TrySendError::Closed(item));
        }
        if !self.fits(&state, size) {
            return Err(TrySendError::Full(item));
        }
        state.queue.push_back((item, size));
        state.bytes += size;
        let reader = state.reader.take();
        drop(state);
        wake(reader);
        Ok(())
    }

    /// An empty pipe takes any item, or a large one could never pass.
    fn fits(&self, state: &State<T, E>, size: usize) -> bool {
        let limits = self.shared.limits;
        state.queue.is_empty()
            || (state.queue.len() < limits.items && state.bytes + size <= limits.bytes)
    }

    /// Whether the reader is gone.
    pub fn is_closed(&self) -> bool {
        lock(&self.shared.state).closed
    }

    /// A second handle that only waits for the reader to leave, for the task
    /// that drops the body while the body owns the sender. Given once.
    pub fn close_watch(&mut self) -> Option<CloseWatch<T, E>> {
        if self.watched {
            return None;
        }
        self.watched = true;
        Some(CloseWatch {
            shared: self.shared.clone(),
        })
    }

    /// The normal end. The reader gets what is in the pipe, then the end.
    pub fn finish(self) {
        self.end(Tail::Done);
    }

    /// The reader gets what is in the pipe, then this error.
    pub fn fail(self, error: E) {
        self.end(Tail::Broke(Fault::Failed(error)));
    }

    /// Only the first end counts. A tail that is not used is dropped after the
    /// lock.
    fn end(&self, tail: Tail<E>) {
        let mut state = lock(&self.shared.state);
        if state.closed || !matches!(state.tail, Tail::Open) {
            drop(state);
            drop(tail);
            return;
        }
        state.tail = tail;
        let reader = state.reader.take();
        drop(state);
        wake(reader);
    }
}

impl<T, E> Drop for PipeSender<T, E> {
    fn drop(&mut self) {
        self.end(Tail::Broke(Fault::Dropped));
    }
}

impl<T, E> fmt::Debug for PipeSender<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PipeSender")
    }
}

/// Waits for the reader of a pipe to close it.
pub struct CloseWatch<T, E> {
    shared: Arc<Shared<T, E>>,
}

impl<T, E> CloseWatch<T, E> {
    pub fn poll_closed(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = lock(&self.shared.state);
        if state.closed {
            return Poll::Ready(());
        }
        let old = store(&mut state.watch, cx);
        drop(state);
        drop(old);
        Poll::Pending
    }

    pub async fn closed(&mut self) {
        poll_fn(|cx| self.poll_closed(cx)).await
    }
}

impl<T, E> fmt::Debug for CloseWatch<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CloseWatch")
    }
}
