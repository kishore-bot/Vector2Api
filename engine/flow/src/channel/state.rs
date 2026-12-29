//! The ring of a channel and what happens to it under its lock.

use std::collections::VecDeque;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use super::Setting;
use crate::sync::{AtomicUsize, Mutex, Ordering, lock};
use crate::wake::{Later, Waiters, Wakes, store};

/// How a channel ended.
pub(crate) enum End<E> {
    Closed,
    Dropped,
    Failed(Arc<E>),
}

/// The hub of a channel: told when the channel has no reader left, so that it
/// takes the key out. A channel that stores nothing has ended by then, and no
/// reader can join it. One that stores items may have a new reader again.
pub(crate) trait Home<T, E>: Send + Sync {
    fn reap(&self, channel: &Arc<Inner<T, E>>);
}

pub(crate) struct Inner<T, E> {
    pub(crate) setting: Setting<T>,
    /// The readers, or 1 once ended. 0 means: a send may do nothing. Written
    /// only under the lock.
    pub(super) gate: AtomicUsize,
    pub(crate) state: Mutex<State<T, E>>,
    pub(super) home: Option<Box<dyn Home<T, E>>>,
}

pub(crate) struct State<T, E> {
    /// Each item with its size.
    pub(super) ring: VecDeque<(Arc<T>, usize)>,
    /// The number of `ring[0]` among all items ever sent.
    pub(super) first: u64,
    pub(super) bytes: usize,
    pub(crate) readers: usize,
    pub(super) waiters: Waiters,
    pub(crate) end: Option<End<E>>,
    /// The waker of the producer, who waits for the end.
    pub(super) producer: Option<Waker>,
    /// Whether a producer was handed out: never two.
    pub(super) produced: bool,
}

impl<T, E> State<T, E> {
    /// The number of the next item.
    pub(super) fn next(&self) -> u64 {
        self.first + self.ring.len() as u64
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    /// Takes the oldest items out until `items` and `bytes` hold. The newest
    /// stays unless `items` is 0.
    pub(super) fn trim(&mut self, items: usize, bytes: usize, out: &mut Later<Arc<T>>) {
        while self.ring.len() > items || (self.bytes > bytes && self.ring.len() > 1) {
            let Some((item, size)) = self.ring.pop_front() else {
                break;
            };
            self.first += 1;
            self.bytes -= size;
            out.push(item);
        }
    }
}

impl<T, E> Inner<T, E> {
    pub(crate) fn new(setting: Setting<T>, home: Option<Box<dyn Home<T, E>>>) -> Self {
        Inner {
            setting,
            gate: AtomicUsize::new(0),
            state: Mutex::new(State {
                ring: VecDeque::new(),
                first: 0,
                bytes: 0,
                readers: 0,
                waiters: Waiters::default(),
                end: None,
                producer: None,
                produced: false,
            }),
            home,
        }
    }

    pub(crate) fn wanted(&self) -> bool {
        if self.setting.stay {
            return lock(&self.state).end.is_none();
        }
        // An ended channel has 1 here: the send then finds out under the lock.
        self.gate.load(Ordering::SeqCst) != 0
    }

    /// Ends the channel under a lock that the caller holds. Nothing happens the
    /// second time: the unused end is given back to be dropped later.
    pub(crate) fn end_in(
        &self,
        state: &mut State<T, E>,
        end: End<E>,
        wakes: &mut Wakes,
    ) -> Option<End<E>> {
        if state.end.is_some() {
            return Some(end);
        }
        state.end = Some(end);
        self.gate.store(1, Ordering::SeqCst);
        state.waiters.drain(wakes);
        if let Some(producer) = state.producer.take() {
            wakes.push(producer);
        }
        None
    }

    /// Ends the channel: readers get what they hold, then the end or the error.
    pub(crate) fn end(self: &Arc<Self>, end: End<E>) {
        let mut wakes = Wakes::new();
        let mut state = lock(&self.state);
        let unused = self.end_in(&mut state, end, &mut wakes);
        let idle = unused.is_none() && state.readers == 0;
        drop(state);
        drop(unused);
        wakes.wake_all();
        if idle {
            self.reap();
        }
    }

    /// Never called with a lock held: the hub takes its own lock first.
    pub(super) fn reap(self: &Arc<Self>) {
        if let Some(home) = &self.home {
            home.reap(self);
        }
    }

    /// A reader leaves. The last one takes away what nobody would ever get. In
    /// a hub that stores nothing it also ends the channel, in the same step:
    /// else a join before the hub hears of it would find a channel with no
    /// value in it and no new producer.
    pub(super) fn leave(self: &Arc<Self>, id: u32) {
        let mut gone = Later::new();
        let mut wakes = Wakes::new();
        let mut state = lock(&self.state);
        state.readers -= 1;
        let waker = state.waiters.leave(id);
        if state.end.is_none() {
            self.gate.store(state.readers, Ordering::SeqCst);
        }
        let last = state.readers == 0;
        if last {
            let keep = if self.setting.stay {
                self.setting.kept()
            } else {
                0
            };
            state.trim(keep, self.setting.bytes, &mut gone);
            if !self.setting.stay && self.home.is_some() && state.end.is_none() {
                // `Closed` holds no data, so nothing is dropped under the lock.
                let _ = self.end_in(&mut state, End::Closed, &mut wakes);
            }
        }
        drop(state);
        drop((waker, gone));
        // Wakes the producer, if the channel ended here.
        wakes.wake_all();
        if last {
            self.reap();
        }
    }

    pub(super) fn wake_readers(&self, state: &mut State<T, E>) -> Wakes {
        let mut wakes = Wakes::new();
        state.waiters.drain(&mut wakes);
        wakes
    }

    pub(super) fn poll_ended(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = lock(&self.state);
        if state.end.is_some() {
            return Poll::Ready(());
        }
        let old = store(&mut state.producer, cx);
        drop(state);
        drop(old);
        Poll::Pending
    }
}
