//! The reading side of a pipe.

use std::collections::VecDeque;
use std::fmt;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll};

use super::{Shared, State, Tail};
use crate::outcome::{Fault, Got};
use crate::sync::{MutexGuard, lock};
use crate::wake::{store, wake};

/// The one reader. Dropping it closes the pipe.
pub struct PipeReader<T, E> {
    shared: Arc<Shared<T, E>>,
}

impl<T, E> PipeReader<T, E> {
    pub(super) fn new(shared: Arc<Shared<T, E>>) -> Self {
        PipeReader { shared }
    }

    /// Waits for one item and appends all that are ready, `max` at most, to
    /// `out`. Use the same `out` again (after clearing it): then a read does not
    /// allocate. `Got::More` means that at least one item was appended.
    pub fn poll_block(
        &mut self,
        cx: &mut Context<'_>,
        max: usize,
        out: &mut Vec<T>,
    ) -> Poll<Result<Got, Fault<E>>> {
        let mut state = lock(&self.shared.state);
        if state.queue.is_empty() {
            return Self::at_tail(state, cx).map(|end| end.map(|()| Got::End));
        }
        let count = max.clamp(1, state.queue.len());
        out.reserve(count);
        for _ in 0..count {
            let Some((item, size)) = state.queue.pop_front() else {
                break;
            };
            state.bytes -= size;
            out.push(item);
        }
        let done = state.queue.is_empty() && matches!(state.tail, Tail::Done);
        Self::made_room(state);
        Poll::Ready(Ok(if done { Got::End } else { Got::More }))
    }

    /// One item. `None` is the normal end.
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Result<Option<T>, Fault<E>>> {
        let mut state = lock(&self.shared.state);
        let Some((item, size)) = state.queue.pop_front() else {
            return Self::at_tail(state, cx).map(|end| end.map(|()| None));
        };
        state.bytes -= size;
        Self::made_room(state);
        Poll::Ready(Ok(Some(item)))
    }

    pub async fn block(&mut self, max: usize, out: &mut Vec<T>) -> Result<Got, Fault<E>> {
        poll_fn(|cx| self.poll_block(cx, max, out)).await
    }

    pub async fn next(&mut self) -> Result<Option<T>, Fault<E>> {
        poll_fn(|cx| self.poll_next(cx)).await
    }

    fn made_room(mut state: MutexGuard<'_, State<T, E>>) {
        let sender = state.sender.take();
        let mine = state.reader.take();
        drop(state);
        drop(mine);
        wake(sender);
    }

    /// The queue is empty: the end, the fault (once) or wait.
    fn at_tail(
        mut state: MutexGuard<'_, State<T, E>>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), Fault<E>>> {
        match std::mem::replace(&mut state.tail, Tail::Done) {
            Tail::Done => Poll::Ready(Ok(())),
            Tail::Broke(fault) => Poll::Ready(Err(fault)),
            Tail::Open => {
                state.tail = Tail::Open;
                let old = store(&mut state.reader, cx);
                drop(state);
                drop(old);
                Poll::Pending
            }
        }
    }

    /// Ends the flow from the reading side. The sender sees it; what is in the
    /// pipe is dropped. Twice does nothing.
    pub fn close(&mut self) {
        let mut state = lock(&self.shared.state);
        state.closed = true;
        state.bytes = 0;
        let queue: VecDeque<_> = std::mem::take(&mut state.queue);
        let tail = std::mem::replace(&mut state.tail, Tail::Done);
        let sender = state.sender.take();
        let watch = state.watch.take();
        let mine = state.reader.take();
        drop(state);
        drop((queue, tail, mine));
        wake(sender);
        wake(watch);
    }
}

impl<T, E> Drop for PipeReader<T, E> {
    fn drop(&mut self) {
        self.close();
    }
}

impl<T, E> fmt::Debug for PipeReader<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PipeReader")
    }
}
