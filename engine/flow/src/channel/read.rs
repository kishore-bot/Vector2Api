//! One reader of a channel.

use std::fmt;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll};

use super::state::State;
use super::{End, Inner};
use crate::outcome::{Fault, Got, Refused};
use crate::sync::{MutexGuard, Ordering, lock};

/// What a read of one item answers.
type Next<T, E> = Poll<Result<Option<Arc<T>>, Fault<Arc<E>>>>;

/// One reader: its place in the ring. Dropping it leaves the channel. A read
/// that is cancelled loses nothing.
pub struct Reader<T, E = String> {
    inner: Arc<Inner<T, E>>,
    id: u32,
    /// The number of the next item to read.
    at: u64,
    missed: u64,
    /// With `latest`: what was given last, so that an equal value is skipped.
    last: Option<Arc<T>>,
    /// The fault was given.
    told: bool,
}

impl<T, E> Reader<T, E> {
    pub(crate) fn join(inner: &Arc<Inner<T, E>>) -> Result<Self, Refused> {
        let mut state = lock(&inner.state);
        Self::join_in(inner, &mut state)
    }

    /// Under the lock that a send takes too: the reader starts at one exact
    /// place.
    fn join_in(inner: &Arc<Inner<T, E>>, state: &mut State<T, E>) -> Result<Self, Refused> {
        if state.end.is_some() {
            return Err(Refused::Closed);
        }
        if state.readers >= inner.setting.readers {
            return Err(Refused::Readers(inner.setting.readers));
        }
        state.readers += 1;
        inner.gate.store(state.readers, Ordering::SeqCst);
        let kept = inner.setting.kept().min(state.ring.len());
        Ok(Reader {
            id: state.waiters.join(),
            at: state.next() - kept as u64,
            inner: inner.clone(),
            missed: 0,
            last: None,
            told: false,
        })
    }

    /// Joins and, if nobody has one yet, takes the producer in the same step.
    pub(crate) fn join_to_produce(inner: &Arc<Inner<T, E>>) -> Result<(Self, bool), Refused> {
        let mut state = lock(&inner.state);
        let reader = Self::join_in(inner, &mut state)?;
        let first = !std::mem::replace(&mut state.produced, true);
        Ok((reader, first))
    }

    /// How many items this reader lost because it was too slow.
    pub fn missed(&self) -> u64 {
        self.missed
    }

    /// One item, shared with the other readers. `None` is the normal end.
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Next<T, E> {
        loop {
            let mut state = lock(&self.inner.state);
            Self::skip_lost(&mut self.at, &mut self.missed, &state);
            let Some((item, _)) = state.ring.get((self.at - state.first) as usize) else {
                return Self::at_end(self.id, &mut self.told, state, cx)
                    .map(|end| end.map(|()| None));
            };
            let item = item.clone();
            self.at += 1;
            let mine = state.waiters.rouse(self.id);
            drop(state);
            drop(mine);
            if let Some(same) = self.inner.setting.same {
                if self.last.as_ref().is_some_and(|last| same(last, &item)) {
                    continue;
                }
                self.last = Some(item.clone());
            }
            return Poll::Ready(Ok(Some(item)));
        }
    }

    /// Waits for one item and appends all that are ready, `max` at most, to
    /// `out`. `Got::More` means that at least one item was appended. Cost: one
    /// lock and one reference count for each item.
    pub fn poll_block(
        &mut self,
        cx: &mut Context<'_>,
        max: usize,
        out: &mut Vec<Arc<T>>,
    ) -> Poll<Result<Got, Fault<Arc<E>>>> {
        if self.inner.setting.same.is_some() {
            // Never more than one value, and it must be compared.
            return self.poll_next(cx).map(|next| {
                next.map(|item| match item {
                    Some(item) => {
                        out.push(item);
                        Got::More
                    }
                    None => Got::End,
                })
            });
        }
        let mut state = lock(&self.inner.state);
        Self::skip_lost(&mut self.at, &mut self.missed, &state);
        let start = (self.at - state.first) as usize;
        let count = (state.ring.len() - start).min(max.max(1));
        if count == 0 {
            return Self::at_end(self.id, &mut self.told, state, cx)
                .map(|end| end.map(|()| Got::End));
        }
        out.reserve(count);
        out.extend(
            state
                .ring
                .range(start..start + count)
                .map(|(item, _)| item.clone()),
        );
        self.at += count as u64;
        let done = matches!(state.end, Some(End::Closed)) && self.at == state.next();
        let mine = state.waiters.rouse(self.id);
        drop(state);
        drop(mine);
        Poll::Ready(Ok(if done { Got::End } else { Got::More }))
    }

    pub async fn next(&mut self) -> Result<Option<Arc<T>>, Fault<Arc<E>>> {
        poll_fn(|cx| self.poll_next(cx)).await
    }

    pub async fn block(&mut self, max: usize, out: &mut Vec<Arc<T>>) -> Result<Got, Fault<Arc<E>>> {
        poll_fn(|cx| self.poll_block(cx, max, out)).await
    }

    fn skip_lost(at: &mut u64, missed: &mut u64, state: &State<T, E>) {
        if *at < state.first {
            *missed += state.first - *at;
            *at = state.first;
        }
    }

    /// Nothing left to read: the end, the fault (once) or wait. The look and
    /// the waker go in under one lock, so no send can fall between them.
    fn at_end(
        id: u32,
        told: &mut bool,
        mut state: MutexGuard<'_, State<T, E>>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), Fault<Arc<E>>>> {
        let fault = match &state.end {
            None => {
                let old = state.waiters.sleep(id, cx);
                drop(state);
                drop(old);
                return Poll::Pending;
            }
            Some(End::Closed) => return Poll::Ready(Ok(())),
            Some(End::Dropped) => Fault::Dropped,
            Some(End::Failed(error)) => Fault::Failed(error.clone()),
        };
        drop(state);
        Poll::Ready(if std::mem::replace(told, true) {
            Ok(())
        } else {
            Err(fault)
        })
    }
}

impl<T, E> Drop for Reader<T, E> {
    fn drop(&mut self) {
        self.inner.leave(self.id);
    }
}

impl<T, E> fmt::Debug for Reader<T, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("missed", &self.missed)
            .finish()
    }
}
